// Builds this week's digest, shares it with the chosen people, and tells
// them it's ready. Runs every Sunday, or from the app's page.
function run(event) {
  const settings = homestead.state.get();
  const people = settings.recipients || [];
  if (people.length === 0) {
    return { sent: false, reason: "No one is chosen yet" };
  }
  const now = new Date();
  const weekAhead = new Date(now.getTime() + 7 * 24 * 3600 * 1000);
  const weekAgo = new Date(now.getTime() - 7 * 24 * 3600 * 1000);

  const events = homestead.records.list("events", {
    filter: `start_time >= timestamp("${now.toISOString()}") && start_time < timestamp("${weekAhead.toISOString()}")`,
    order_by: "start_time",
    max_page_size: 50,
  }).results;
  const done = homestead.records.list("tasks", {
    filter: `done == true && complete_time >= timestamp("${weekAgo.toISOString()}")`,
    max_page_size: 100,
  }).results;
  const photos = homestead.records.list("photos", {
    filter: `capture_time >= timestamp("${weekAgo.toISOString()}")`,
    order_by: "-capture_time",
    max_page_size: 12,
  }).results;

  const files = [...new Set(photos.map((p) => p.blob).filter(Boolean))];
  const share = homestead.surfaces.publish("week", {
    people,
    data: {
      week_of: now.toISOString().slice(0, 10),
      coming_up: events.map((e) => ({ title: e.title, start_time: e.start_time })),
      done: done.map((t) => t.title),
      photos: photos.map((p) => ({
        blob: p.blob,
        caption: p.caption || "",
        capture_time: p.capture_time || null,
      })),
    },
    files,
    share: settings.share || undefined,
  });
  homestead.state.update({ share: share.path, last_sent: now.toISOString() });
  homestead.notify(people, "This week at home is ready", { share: share.path });
  return {
    sent: true,
    events: events.length,
    done: done.length,
    photos: photos.length,
    to: people,
  };
}
