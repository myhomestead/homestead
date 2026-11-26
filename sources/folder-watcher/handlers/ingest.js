// Watches a configured folder and emits one "file" IngestItem per file.

const TEMP_SUFFIXES = [".tmp", ".part", ".crdownload", ".download", "~"];

function shouldSkip(relPath, cfg) {
  const archiveFolder = String(cfg.archive_folder || "Imported").replace(/^\/+|\/+$/g, "");
  if (archiveFolder && (relPath === archiveFolder || relPath.startsWith(archiveFolder + "/"))) {
    return true;
  }
  const segments = relPath.split("/");
  const name = segments[segments.length - 1] || "";
  if (cfg.ignore_hidden !== false) {
    if (segments.some((s) => s.startsWith("."))) return true;
    const lower = name.toLowerCase();
    if (lower === "thumbs.db" || lower === "desktop.ini") return true;
    if (TEMP_SUFFIXES.some((sfx) => lower.endsWith(sfx))) return true;
  }
  const exts = Array.isArray(cfg.extensions) ? cfg.extensions : [];
  if (exts.length > 0) {
    const dot = name.lastIndexOf(".");
    if (dot < 0) return true;
    const ext = name.slice(dot + 1).toLowerCase();
    const allowed = exts.map((e) => String(e).replace(/^\./, "").toLowerCase());
    if (!allowed.includes(ext)) return true;
  }
  return false;
}

function titleFromFileName(name) {
  const dot = name.lastIndexOf(".");
  const base = dot > 0 ? name.slice(0, dot) : name;
  return base.replace(/[_-]+/g, " ").trim() || name;
}

function run(event) {
  const cfg = (event && event.config) || {};
  const isPreview = event && event.type === "preview";
  const limit = isPreview && typeof event.limit === "number" ? event.limit : 200;
  const archiveMode = cfg.archive_mode === "move_to_imported" ? "move_to_imported" : "keep";
  const archiveFolder = String(cfg.archive_folder || "Imported");
  const useSubfolderTags = cfg.subfolder_tags !== false;

  const entries =
    event && event.type === "watch" && Array.isArray(event.files)
      ? event.files
      : homestead.fs.list();

  let emittedCount = 0;
  for (const entry of entries) {
    if (emittedCount >= limit) break;
    const relPath = entry && entry.path;
    if (!relPath || shouldSkip(relPath, cfg)) continue;

    const imported = homestead.fs.importToBlob(relPath);
    const segments = relPath.split("/");
    const fileName = imported.file_name || segments[segments.length - 1] || "file";
    const folders = segments.slice(0, -1).filter(Boolean);
    const tags = useSubfolderTags ? folders : [];

    const externalId =
      archiveMode === "move_to_imported"
        ? `file:sha256:${imported.sha256}`
        : `file:${relPath}`;

    const occurred =
      typeof imported.mtime === "number" && imported.mtime > 0
        ? new Date(imported.mtime * 1000).toISOString()
        : undefined;

    homestead.ingest.emit({
      external_id: externalId,
      content_hash: `sha256:${imported.sha256}`,
      kind: "file",
      occurred_time: occurred,
      title: titleFromFileName(fileName),
      blobs: [
        {
          blob: imported.blob,
          role: "primary",
          file_name: fileName,
          mime_type: imported.mime_type,
        },
      ],
      data: {
        relative_path: relPath,
        file_name: fileName,
        bytes: imported.bytes,
      },
      hints: {
        tags,
        folder: folders.length > 0 ? folders[folders.length - 1] : undefined,
      },
    });
    emittedCount += 1;

    if (archiveMode === "move_to_imported" && !isPreview) {
      homestead.fs.archive(relPath, archiveFolder);
    }
  }

  homestead.log(`Scanned ${entries.length} files, emitted ${emittedCount}.`);
}
