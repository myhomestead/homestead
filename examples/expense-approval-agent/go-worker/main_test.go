package main

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"reflect"
	"testing"
	"time"
)

func TestCheckPolicy(t *testing.T) {
	for _, tc := range []struct {
		amount   float64
		recheck  bool
		decision string
	}{
		{5000, false, "allow"},
		{5000, true, "mutate"},
		{5000.01, false, "reject"},
		{5000.01, true, "reject"},
	} {
		result := checkPolicy(invocation{Next: expense{Amount: tc.amount}, Recheck: tc.recheck})
		if result["decision"] != tc.decision {
			t.Errorf("amount=%v recheck=%v: got %v, want %s", tc.amount, tc.recheck, result, tc.decision)
		}
		if tc.decision == "reject" && result["status"] != 422 {
			t.Errorf("missing rejection status: %v", result)
		}
		if tc.decision == "mutate" && !reflect.DeepEqual(result["patch"], map[string]string{"policy_check": "rechecked_on_approval"}) {
			t.Errorf("missing recheck stamp: %v", result)
		}
	}
}

func TestPayoutRetryAndShutdown(t *testing.T) {
	ctx, stop := context.WithTimeout(context.Background(), 5*time.Second)
	defer stop()

	// Attempt one simulates a gateway failure. Attempt two writes the payout
	// but fails to update the expense. Stop during the third delivery.
	var attempt, creates, patches, failures, completions int
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var body map[string]any
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
			stop()
			return
		}
		wantToken := "worker"
		switch r.Method + " " + r.URL.Path {
		case "POST /v1/workers/payout-worker:poll":
			attempt++
			if attempt == 3 {
				stop()
			}
			fmt.Fprintf(w, `{"invocations":[{
				"kind":"after_update", "collection":"expenses", "record_id":"laptop",
				"record":{"path":"expenses/laptop","amount":1850},
				"invocation_id":"inv1", "lease_token":"lease%d", "token":"scoped", "attempt":%d
			}]}`, attempt, attempt)
		case "POST /v1/payouts":
			wantToken = "scoped"
			creates++
			if r.URL.Query().Get("id") != "inv1" || body["invocation_id"] != "inv1" ||
				body["amount"] != 1850.0 || body["expense"] != "expenses/laptop" || body["attempts_seen"] != float64(attempt) {
				t.Errorf("unexpected payout: %v", body)
			}
			if creates == 1 {
				w.WriteHeader(http.StatusCreated)
			} else {
				w.WriteHeader(http.StatusConflict)
			}
		case "PATCH /v1/expenses/laptop":
			wantToken = "scoped"
			patches++
			if r.Header.Get("Content-Type") != "application/merge-patch+json" || body["payout_status"] != "paid" {
				t.Errorf("unexpected expense update: %v", body)
			}
			if patches == 1 {
				w.WriteHeader(http.StatusServiceUnavailable)
			}
		case "POST /v1/invocations/inv1:fail":
			failures++
			if body["lease_token"] != fmt.Sprintf("lease%d", attempt) || body["retryable"] != true || body["status"] != 503.0 {
				t.Errorf("unexpected failure: %v", body)
			}
		case "POST /v1/invocations/inv1:complete":
			completions++
			want := map[string]any{"status": "deduplicated", "payout": "payouts/inv1", "attempt": 3.0}
			if body["lease_token"] != "lease3" || !reflect.DeepEqual(body["result"], want) {
				t.Errorf("unexpected completion: %v", body)
			}
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL)
			stop()
		}
		if r.Header.Get("Authorization") != "Bearer "+wantToken {
			t.Errorf("wrong token for %s", r.URL.Path)
		}
	}))
	defer server.Close()
	w := worker{base: server.URL + "/v1/", token: "worker", client: server.Client(), simulateFailure: true}
	w.run(ctx)
	if attempt != 3 || creates != 2 || patches != 2 || failures != 2 || completions != 1 {
		t.Fatalf("polls=%d creates=%d patches=%d failures=%d completions=%d", attempt, creates, patches, failures, completions)
	}
}
