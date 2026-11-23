import { connect } from "/_homestead/sdk.js";

const homestead = await connect();
const settings = await homestead.state.get();
const chosen = new Set(settings.recipients || []);
const people = await homestead.records.listAll("people", { order_by: "display_name" });

document.getElementById("people").replaceChildren(
  ...people.map((p) => {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.className = "person-check";
    box.checked = chosen.has(p.path);
    box.addEventListener("change", async () => {
      box.checked ? chosen.add(p.path) : chosen.delete(p.path);
      await homestead.state.update({ recipients: [...chosen] });
    });
    const label = document.createElement("label");
    label.className = "person-label";
    label.append(box, p.display_name);
    const li = document.createElement("li");
    li.append(label);
    return li;
  }),
);

const status = document.getElementById("status");
if (settings.last_sent) status.textContent = `Last sent ${new Date(settings.last_sent).toLocaleString()}.`;
document.getElementById("send").addEventListener("click", async () => {
  status.textContent = "Sending…";
  const run = await homestead.handlers.run("send");
  status.textContent = run.result && run.result.sent ? "Sent." : (run.result && run.result.reason) || run.error || "Didn't send.";
});
