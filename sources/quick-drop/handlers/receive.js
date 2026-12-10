// Handles write-only inbound drops from iOS Shortcuts, curl, or browser clippers.

function run(event) {
  const cfg = (event && event.config) || {};
  const req = (event && event.request) || {};
  const defaultTags = Array.isArray(cfg.default_tags) ? cfg.default_tags : [];

  const isJson = String(req.content_type || "").toLowerCase().split(";")[0].trim() === "application/json";
  if (isJson && req.body_json && typeof req.body_json === "object") {
    const j = req.body_json;
    const tags = [...defaultTags, ...(Array.isArray(j.tags) ? j.tags.map(String) : [])];
    const title = typeof j.title === "string" && j.title.trim() ? j.title.trim() : (j.url || "Quick note");
    const text = typeof j.text === "string" ? j.text : "";
    const isLink = typeof j.url === "string" && j.url.trim().length > 0;
    const blob = text
      ? homestead.blobs.putText(text, { mime_type: "text/plain", file_name: "note.txt" })
      : null;

    homestead.ingest.emit({
      external_id: `drop:sha256:${req.body_sha256}`,
      content_hash: `sha256:${req.body_sha256}`,
      kind: isLink ? "link" : "file",
      occurred_time: req.received_time,
      title,
      text,
      blobs: blob
        ? [{ blob: blob.blob, role: "primary", file_name: "note.txt", mime_type: "text/plain" }]
        : [],
      data: { url: j.url || null },
      source_url: isLink ? j.url : undefined,
      hints: { tags },
    });
    return;
  }

  const fileName = req.file_name || `drop-${String(req.body_sha256 || "").slice(0, 8)}`;
  const dot = fileName.lastIndexOf(".");
  const title = (dot > 0 ? fileName.slice(0, dot) : fileName).replace(/[_-]+/g, " ").trim() || fileName;

  homestead.ingest.emit({
    external_id: `drop:sha256:${req.body_sha256}`,
    content_hash: `sha256:${req.body_sha256}`,
    kind: "file",
    occurred_time: req.received_time,
    title,
    blobs: [
      {
        blob: req.body_blob,
        role: "primary",
        file_name: fileName,
        mime_type: req.content_type || "application/octet-stream",
      },
    ],
    data: { file_name: fileName, bytes: req.body_bytes },
    hints: { tags: defaultTags },
  });
}
