// Command go-worker runs the expense example's payout-worker over HTTP.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"
)

type worker struct {
	base, token     string
	client          *http.Client
	simulateFailure bool
}

type expense struct {
	Path   string  `json:"path"`
	Amount float64 `json:"amount"`
}

type invocation struct {
	ID         string   `json:"invocation_id"`
	Lease      string   `json:"lease_token"`
	Token      string   `json:"token"`
	Kind       string   `json:"kind"`
	Collection string   `json:"collection"`
	RecordID   string   `json:"record_id"`
	Attempt    int      `json:"attempt"`
	Recheck    bool     `json:"approval_recheck"`
	Next       expense  `json:"next"`
	Record     *expense `json:"record"`
}

func main() {
	base := strings.TrimRight(os.Getenv("HOMESTEAD_URL"), "/")
	if base == "" {
		base = "http://127.0.0.1:8787"
	}
	w := worker{
		base:            base + "/v1/",
		token:           os.Getenv("HOMESTEAD_WORKER_TOKEN"),
		client:          &http.Client{Timeout: 4 * time.Second},
		simulateFailure: os.Getenv("SIMULATE_FAILURE") != "0",
	}
	if w.token == "" {
		log.Fatal("Set HOMESTEAD_WORKER_TOKEN to the worker token printed by setup.mjs")
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	log.Print("Starting payout-worker")
	w.run(ctx)
}

// Stop polling on shutdown, but finish reporting any work already leased.
// A short poll and bounded requests keep the worker within its 30-second lease.
func (w worker) run(ctx context.Context) {
	for ctx.Err() == nil {
		var batch struct {
			Invocations []invocation `json:"invocations"`
		}
		poll := map[string]int{"wait_ms": 400, "max_items": 1, "lease_seconds": 30}
		if err := w.call("POST", "workers/payout-worker:poll", w.token, poll, &batch); err != nil {
			log.Printf("poll: %v", err)
			select {
			case <-ctx.Done():
				return
			case <-time.After(time.Second):
				continue
			}
		}
		for _, inv := range batch.Invocations {
			if err := w.handle(inv); err != nil {
				log.Printf("report %s: %v", inv.ID, err)
			}
		}
	}
}

func (w worker) handle(inv invocation) error {
	path := "invocations/" + url.PathEscape(inv.ID)
	fail := func(status int, detail string) error {
		log.Printf("%s %s attempt %d failed (%d)", inv.Kind, inv.ID, inv.Attempt, status)
		return w.call("POST", path+":fail", w.token, map[string]any{
			"lease_token": inv.Lease, "status": status, "detail": detail,
			"retryable": status >= 500 || status == 429,
		}, nil)
	}
	var result map[string]any
	switch {
	case inv.Collection != "expenses":
		return fail(404, "expected an expense hook")
	case inv.Kind == "before_update":
		result = checkPolicy(inv)
	case inv.Kind == "after_update":
		if w.simulateFailure && inv.Attempt == 1 {
			return fail(503, "simulated payment gateway timeout")
		}
		if inv.Token == "" {
			return fail(403, "payout requires a scoped invocation token")
		}
		payout, err := w.pay(inv)
		if err != nil {
			if status, ok := err.(httpError); ok {
				return fail(int(status), err.Error())
			}
			return fail(500, err.Error())
		}
		result = payout
	default:
		return fail(404, "unsupported expense hook")
	}
	if err := w.call("POST", path+":complete", w.token, map[string]any{
		"lease_token": inv.Lease, "result": result,
	}, nil); err != nil {
		return err
	}
	log.Printf("%s %s attempt %d: %v", inv.Kind, inv.ID, inv.Attempt, result)
	return nil
}

func checkPolicy(inv invocation) map[string]any {
	if inv.Next.Amount > 5000 {
		return map[string]any{"decision": "reject", "status": 422, "detail": "Expense exceeds $5,000 policy cap"}
	}
	if inv.Recheck {
		return map[string]any{"decision": "mutate", "patch": map[string]string{"policy_check": "rechecked_on_approval"}}
	}
	return map[string]any{"decision": "allow"}
}

func (w worker) pay(inv invocation) (map[string]any, error) {
	rec := inv.Record
	if rec == nil {
		rec = &inv.Next
	}
	expensePath := rec.Path
	if expensePath == "" {
		expensePath = "expenses/" + inv.RecordID
	}
	// Reserve the invocation ID as the payout ID. The scoped token can write
	// payouts but may not see existing records in a list.
	body := map[string]any{
		"invocation_id": inv.ID, "expense": expensePath, "amount": rec.Amount,
		"status": "paid", "attempts_seen": inv.Attempt, "owner": "groups/finance",
	}
	status := "paid"
	err := w.call("POST", "payouts?id="+url.QueryEscape(inv.ID), inv.Token, body, nil)
	if err == httpError(http.StatusConflict) {
		status = "deduplicated"
	} else if err != nil {
		return nil, err
	}
	// A previous attempt may have created the payout but missed this update.
	if err := w.call("PATCH", "expenses/"+url.PathEscape(inv.RecordID), inv.Token, map[string]string{"payout_status": "paid"}, nil); err != nil {
		return nil, err
	}
	return map[string]any{"status": status, "payout": "payouts/" + inv.ID, "attempt": inv.Attempt}, nil
}

type httpError int

func (e httpError) Error() string { return fmt.Sprintf("HTTP %d: %s", e, http.StatusText(int(e))) }

func (w worker) call(method, path, token string, body, out any) error {
	var buf bytes.Buffer
	if err := json.NewEncoder(&buf).Encode(body); err != nil {
		return err
	}
	req, err := http.NewRequest(method, w.base+path, &buf)
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+token)
	if method == "PATCH" {
		req.Header.Set("Content-Type", "application/merge-patch+json")
	} else {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := w.client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode == http.StatusAccepted {
		// A pending proposal has not committed the payout.
		return fmt.Errorf("record change still awaiting approval")
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return httpError(resp.StatusCode)
	}
	if out != nil {
		return json.NewDecoder(resp.Body).Decode(out)
	}
	return nil
}
