// External Pica PsychoScript plugin: Heading Normalizer
// Uses only the 3 host sandbox primitives: __pica(op, json), __print(msg), __guide().

const receivedEvents = [];

function utf8ByteLen(str) {
  let bytes = 0;
  for (let i = 0; i < str.length; i += 1) {
    const code = str.charCodeAt(i);
    if (code <= 0x7f) {
      bytes += 1;
    } else if (code <= 0x7ff) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function normalizeAtxHeadingLine(line) {
  let hashes = 0;
  while (hashes < line.length && hashes < 7 && line.charCodeAt(hashes) === 35) {
    hashes += 1;
  }
  if (hashes === 0 || hashes > 6) {
    return null;
  }
  const rest = line.slice(hashes);
  if (rest.length === 0 || (rest[0] !== " " && rest[0] !== "\t")) {
    return null;
  }
  const body = rest.trim();
  if (body.length === 0) {
    return null;
  }
  const normalized = "#".repeat(hashes) + " " + body;
  return normalized === line ? null : normalized;
}

function collectHeadingEdits(text) {
  const edits = [];
  let offset = 0;
  let inFence = false;
  let idx = 0;
  const len = text.length;

  while (idx < len) {
    let lineEnd = text.indexOf("\n", idx);
    let newlineLen = 1;
    if (lineEnd === -1) {
      lineEnd = len;
      newlineLen = 0;
    }
    let contentEnd = lineEnd;
    let crLen = 0;
    if (contentEnd > idx && text.charCodeAt(contentEnd - 1) === 13) {
      contentEnd -= 1;
      crLen = 1;
    }
    const line = text.slice(idx, contentEnd);
    const lineBytes = utf8ByteLen(line);
    const trimmed = line.trim();
    if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
      inFence = !inFence;
    } else if (!inFence) {
      const replacement = normalizeAtxHeadingLine(line);
      if (replacement !== null) {
        edits.push({
          start: offset,
          end: offset + lineBytes,
          replacement,
        });
      }
    }
    offset += lineBytes + crLen + newlineLen;
    idx = lineEnd + newlineLen;
  }

  return edits;
}

module.exports = {
  onEvent(eventName, payload) {
    receivedEvents.push({ event: eventName, payload });
  },

  runCommand(commandId, options) {
    if (commandId !== "normalize_headings") {
      throw new Error(`Unknown command: ${commandId}`);
    }
    const opts = options || {};
    const dryRun = Boolean(opts.dry_run);
    const guide = JSON.parse(__guide());

    let path = opts.path;
    if (!path) {
      const ctx = JSON.parse(__pica("editor.get_context", "{}"));
      path = ctx.path;
    }
    if (!path) {
      throw new Error("No active document to normalize");
    }

    const doc = JSON.parse(__pica("doc.read", JSON.stringify({ path })));
    const edits = collectHeadingEdits(doc.text || "");
    if (edits.length === 0) {
      __print(`[heading-normalizer] ${path}: already normalized`);
      return {
        path,
        normalized: 0,
        dry_run: dryRun,
        applied: false,
        preview_text: doc.text,
        contract_ops: guide.operations ? guide.operations.length : 0,
        drained_events: receivedEvents.length,
      };
    }

    const res = JSON.parse(
      __pica(
        "doc.apply_edits",
        JSON.stringify({
          path,
          expected_revision: doc.revision,
          edits,
          dry_run: dryRun,
        }),
      ),
    );
    __print(
      `[heading-normalizer] ${path}: ${edits.length} heading(s) ${dryRun ? "previewed" : "normalized"}`,
    );
    return {
      path,
      normalized: edits.length,
      dry_run: dryRun,
      applied: Boolean(res.applied),
      preview_text: res.preview_text,
      contract_ops: guide.operations ? guide.operations.length : 0,
      drained_events: receivedEvents.length,
    };
  },
};
