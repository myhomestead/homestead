// Universal intake handler for Documents (accepts "file" and "email" envelopes
// from Gmail, Watched Folders, Quick Drop, or any future Source plugin).

function uniqueStrings(list) {
  const seen = new Set();
  const out = [];
  for (const raw of list || []) {
    const s = String(raw || "").trim();
    if (s && !seen.has(s)) {
      seen.add(s);
      out.push(s);
    }
  }
  return out;
}

function buildDocBody(item, blobEntry, pipeline, fallbackTitle) {
  const hintTags = (item.hints && Array.isArray(item.hints.tags)) ? item.hints.tags : [];
  const defTags = (pipeline && pipeline.defaults && Array.isArray(pipeline.defaults.tags))
    ? pipeline.defaults.tags
    : [];
  const tags = uniqueStrings([...hintTags, ...defTags]);
  const data = (item.data && typeof item.data === "object") ? item.data : {};

  const extractedParts = [];
  if (item.text && String(item.text).trim()) extractedParts.push(String(item.text).trim());
  if (blobEntry && blobEntry.extracted_text && String(blobEntry.extracted_text).trim()) {
    extractedParts.push(String(blobEntry.extracted_text).trim());
  }
  const extractedText = extractedParts.join("\n\n").slice(0, 200000);

  const body = {
    title: fallbackTitle || item.title || (blobEntry && blobEntry.file_name) || "Untitled document",
    file: blobEntry.blob,
    mime_type: blobEntry.mime_type || "application/octet-stream",
    file_name: blobEntry.file_name || undefined,
    doc_type: "unknown",
    parse_status: "pending",
    review_status: "needs_review",
    source_kind: item.kind || "file",
    source_label: (pipeline && pipeline.display_name) || (pipeline && pipeline.source_id) || "Pipeline",
    source_sender: data.from || data.relative_path || undefined,
    source_url: item.source_url || undefined,
    group_key: item.group_key || undefined,
    tags,
  };
  if (blobEntry.thumbnail_blob) body.thumbnail = blobEntry.thumbnail_blob;
  if (extractedText) body.extracted_text = extractedText;
  if (item.occurred_time) body.document_date = item.occurred_time;
  return body;
}

function run(event) {
  const type = (event && event.type) || "ingest.create";
  const existing = Array.isArray(event && event.existing_records) ? event.existing_records : [];

  if (type === "ingest.delete") {
    for (const path of existing) {
      try {
        homestead.records.delete(path);
      } catch (_) {
        // already deleted
      }
    }
    return { deleted: existing };
  }

  const item = (event && event.item) || {};
  const pipeline = (event && event.pipeline) || {};
  const blobs = Array.isArray(item.blobs) ? item.blobs : [];

  if (type === "ingest.update" && existing.length > 0) {
    const primaryBlob = blobs.find((b) => b.role === "attachment") || blobs[0] || null;
    for (const path of existing) {
      let cur = null;
      try {
        cur = homestead.records.get(path);
      } catch (_) {
        continue;
      }
      const patch = {};
      if (!cur.title_edited && item.title) patch.title = item.title;
      if (primaryBlob) {
        patch.file = primaryBlob.blob;
        if (primaryBlob.thumbnail_blob) patch.thumbnail = primaryBlob.thumbnail_blob;
        if (primaryBlob.extracted_text) patch.extracted_text = primaryBlob.extracted_text;
      }
      if (Object.keys(patch).length > 0) {
        homestead.records.update(path, patch);
      }
    }
    return { records: existing };
  }

  // ingest.create: multi-attachment emails fan out into linked documents
  const attachments = blobs.filter((b) => b.role === "attachment");
  if (item.kind === "email" && attachments.length > 0) {
    const createdPaths = [];
    for (const att of attachments) {
      const title = att.file_name || item.title || "Email attachment";
      const rec = homestead.records.create("documents", buildDocBody(item, att, pipeline, title));
      createdPaths.push(rec.path);
    }
    for (let i = 1; i < createdPaths.length; i += 1) {
      homestead.links.create(createdPaths[0], "same_email", createdPaths[i]);
    }
    homestead.log(`Ingested email "${item.title || ""}" as ${createdPaths.length} linked documents.`);
    return { records: createdPaths };
  }

  const primary = blobs[0];
  if (!primary || !primary.blob) {
    homestead.log(`Skipped item ${item.external_id || ""} with no file blob.`);
    return { records: [] };
  }

  const rec = homestead.records.create("documents", buildDocBody(item, primary, pipeline, item.title));
  return { records: [rec.path] };
}
