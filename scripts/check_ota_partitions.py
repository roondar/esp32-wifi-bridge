"""Check proposed 4 MiB OTA partition geometry and optional application size."""
import csv
import pathlib
import sys

FLASH = 4 * 1024 * 1024
with pathlib.Path(sys.argv[1]).open() as source:
    entries = [
        (r[0].strip(), r[1].strip(), int(r[3], 0), int(r[4], 0))
        for r in csv.reader(line for line in source if line.strip() and not line.startswith("#"))
    ]
previous_end = 0x9000
for name, kind, offset, size in sorted(entries, key=lambda row: row[2]):
    assert offset >= previous_end, f"Overlap: {name}"
    assert offset % (0x10000 if kind == "app" else 0x1000) == 0, f"Alignment: {name}"
    assert size > 0 and size % 0x1000 == 0, f"Size: {name}"
    previous_end = offset + size
    assert previous_end <= FLASH, f"Outside flash: {name}"
slots = {name: size for name, kind, _, size in entries if kind == "app"}
assert set(slots) == {"ota_0", "ota_1"} and slots["ota_0"] == slots["ota_1"]
assert any(name == "otadata" and size >= 0x2000 for name, _, _, size in entries)
if len(sys.argv) > 2:
    size = pathlib.Path(sys.argv[2]).stat().st_size
    assert size <= min(slots.values()), f"Application too large: {size}"
print(f"Partition geometry OK: {slots}; flash end 0x{previous_end:x}")
