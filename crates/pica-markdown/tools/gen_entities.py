#!/usr/bin/env python3
"""Generates `src/inline/entities_table.bin` from the WHATWG named character
reference list.

Usage:
    curl -o entities.json https://html.spec.whatwg.org/entities.json
    python3 tools/gen_entities.py entities.json src/inline/entities_table.bin

Only the `;`-terminated names are kept (CommonMark recognises no others).
Binary layout (little-endian):
    [0..4]           entry count N (u32)
    [4..4 + 4*N]     N byte offsets (u32) sorted by entity name
    records          [name_len: u8][val_len: u8][name bytes][utf-8 value bytes]
"""
import json
import struct
import sys


def main(src_path, out_path):
    with open(src_path, encoding="utf-8") as handle:
        data = json.load(handle)
    entries = {}
    for key, value in data.items():
        if key.startswith("&") and key.endswith(";"):
            entries[key[1:-1]] = value["characters"]
    names = sorted(entries, key=lambda name: name.encode("utf-8"))

    header_size = 4 + 4 * len(names)
    offsets = []
    records = bytearray()
    for name in names:
        name_b = name.encode("utf-8")
        val_b = entries[name].encode("utf-8")
        offsets.append(header_size + len(records))
        records.append(len(name_b))
        records.append(len(val_b))
        records.extend(name_b)
        records.extend(val_b)

    blob = bytearray(struct.pack("<I", len(names)))
    for off in offsets:
        blob.extend(struct.pack("<I", off))
    blob.extend(records)

    with open(out_path, "wb") as handle:
        handle.write(blob)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
