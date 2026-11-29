// Accepts PDFs, scans, bills, receipts, and photos dropped into the Universal
// Household Inbox and files them as a `documents` record so `classify` and any
// downstream Bridges (such as Receipts) run automatically.

function titleFromFilename(name) {
  if (typeof name !== "string" || !name.trim()) return "Uploaded document";
  return name.replace(/\.[^.]+$/, "").replace(/[_-]+/g, " ").trim() || name.trim();
}

function run(event) {
  const input = (event && event.input) || {};
  const blob = typeof input.blob === "string" && input.blob.startsWith("blobs/") ? input.blob : null;
  if (!blob) {
    return { skipped: "missing_blob" };
  }
  const fileName = typeof input.file_name === "string" ? input.file_name.trim() : "";
  const mimeType = typeof input.mime_type === "string" ? input.mime_type.trim() : "";
  const notes = typeof input.text === "string" ? input.text.trim() : "";
  const doc = {
    title: titleFromFilename(fileName),
    title_edited: false,
    file: blob,
    doc_type: "unknown",
    parse_status: "pending",
  };
  if (fileName) doc.file_name = fileName;
  if (mimeType) doc.mime_type = mimeType;
  if (notes) doc.notes = notes;
  const created = homestead.records.create("documents", doc);
  homestead.log(`Filed inbox document "${doc.title}" -> ${created.path}`);
  return created;
}
