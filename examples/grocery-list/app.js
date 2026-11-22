// A shared list on the core `tasks` type: every grocery is a task on the
// "Groceries" list, so other apps (and the steward) understand it too.
import { connect } from "/_homestead/sdk.js";

const LIST = "Groceries";
const homestead = await connect();
const list = document.getElementById("list");

async function load() {
  const { results } = await homestead.records.list("tasks", {
    filter: `list == "${LIST}" && done == false`,
    order_by: "create_time",
    max_page_size: 200,
  });
  list.replaceChildren(...results.map(row));
  document.getElementById("empty").hidden = results.length > 0;
}

function row(task) {
  const box = document.createElement("input");
  box.type = "checkbox";
  box.addEventListener("change", async () => {
    box.disabled = true;
    await homestead.records.update(task.path, { done: true, complete_time: new Date().toISOString() });
    await load();
  });
  const label = document.createElement("label");
  label.append(box, " ", task.title);
  const li = document.createElement("li");
  li.append(label);
  return li;
}

document.getElementById("add").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const input = document.getElementById("item");
  const title = input.value.trim();
  if (!title) return;
  await homestead.records.create("tasks", { title, list: LIST, done: false });
  input.value = "";
  await load();
});

await load();
