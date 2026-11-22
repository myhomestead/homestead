// The page guests see. It shows only the share's snapshot: guests never
// read records.
import { connect } from "/_homestead/sdk.js";

const homestead = await connect();
const { data } = await homestead.share.content();
const item = (text) => {
  const li = document.createElement("li");
  li.textContent = text;
  return li;
};
document.getElementById("coming").replaceChildren(
  ...data.coming_up.map((e) => item(`${new Date(e.start_time).toLocaleString([], { weekday: "long", hour: "numeric", minute: "2-digit" })} · ${e.title}`)),
);
document.getElementById("done").replaceChildren(...data.done.map(item));
const heart = document.getElementById("heart");
heart.addEventListener("click", async () => {
  await homestead.share.respond("❤️");
  heart.textContent = "Sent ❤️";
  heart.disabled = true;
});
