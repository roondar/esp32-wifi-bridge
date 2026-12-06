"""Check the exact 4 MiB serial layout and erased data partitions."""
import sys
from pathlib import Path


def main():
    image = Path(sys.argv[1]).read_bytes()
    app = Path(sys.argv[2]).read_bytes()
    assert len(image) == 0x400000, "Expected exactly 4 MiB"
    assert image[0x1000] == 0xE9, "Missing ESP32 bootloader"
    assert image[0x8000:0x8002] == b"\xaa\x50", "Missing partition table"
    assert app and app[0] == 0xE9 and len(app) <= 0x1e0000
    assert image[0x20000:0x20000 + len(app)] == app, "Incorrect OTA_0 image"
    assert image[0x9000:0x20000] == b"\xff" * (0x20000 - 0x9000), "Data partitions not erased"
    assert image[0x20000 + len(app):] == b"\xff" * (0x400000 - 0x20000 - len(app)), "Unexpected trailing data"
    print("Verified 4 MiB image, OTA_0 application and blank data/OTA_1")


if __name__ == "__main__":
    main()
