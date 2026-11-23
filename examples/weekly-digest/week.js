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

const photos = Array.isArray(data.photos) ? data.photos : [];
if (photos.length > 0) {
  document.getElementById("photos-section").hidden = false;
  document.getElementById("photos").replaceChildren(
    ...photos.map((p) => {
      const fig = document.createElement("figure");
      fig.className = "hs-card photo-card";
      if (p.blob) {
        const img = document.createElement("img");
        img.src = homestead.blobs.url(p.blob);
        img.alt = p.caption || "Family photo";
        img.className = "photo-img";
        fig.append(img);
      }
      if (p.caption) {
        const cap = document.createElement("figcaption");
        cap.className = "hs-muted photo-caption";
        cap.textContent = p.caption;
        fig.append(cap);
      }
      return fig;
    }),
  );
}

const coming = Array.isArray(data.coming_up) ? data.coming_up : [];
document.getElementById("coming").replaceChildren(
  ...(coming.length
    ? coming.map((e) => item(`${new Date(e.start_time).toLocaleString([], { weekday: "long", hour: "numeric", minute: "2-digit" })} · ${e.title}`))
    : [item("Nothing scheduled yet.")]),
);

const done = Array.isArray(data.done) ? data.done : [];
document.getElementById("done").replaceChildren(
  ...(done.length ? done.map(item) : [item("Quiet week so far.")]),
);

const heart = document.getElementById("heart");
heart.addEventListener("click", async () => {
  await homestead.share.respond("❤️");
  heart.textContent = "Sent ❤️";
  heart.disabled = true;
});
