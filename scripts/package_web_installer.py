"""Package a private, already merged 4 MiB RustBridge image for Web Serial.

This script checks basic image layout, not its signature or hardware compatibility.
Never publish the generated directory: firmware currently embeds credentials.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

FLASH = 4 * 1024 * 1024
ROOT = Path(__file__).resolve().parents[1]

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--merged-image", required=True, type=Path)
    parser.add_argument("--vendor-dir", required=True, type=Path,
                        help="Trusted local esp-web-tools dist/web directory")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--private-image-confirmed", action="store_true", required=True)
    args = parser.parse_args()
    image = args.merged_image.read_bytes()
    if not 0x20000 < len(image) <= FLASH:
        parser.error("Expected a complete merged image, no larger than 4 MiB")
    if image[0x1000] != 0xe9 or image[0x8000:0x8002] != b"\xaa\x50" or image[0x20000] != 0xe9:
        parser.error("Missing ESP32 bootloader, partition table or OTA_0 image at expected offsets")
    if not (args.vendor_dir / "install-button.js").is_file():
        parser.error("Missing local ESP Web Tools installer module")
    if args.output.exists():
        parser.error("Output directory already exists; choose a fresh private directory")
    args.output.mkdir(mode=0o700, parents=True)
    shutil.copyfile(ROOT / "installer/index.html", args.output / "index.html")
    shutil.copytree(args.vendor_dir, args.output / "vendor")
    (args.output / "rustbridge-merged.bin").write_bytes(image)
    manifest = {
        "name": "RustBridge (experimental)",
        "version": args.version,
        "new_install_prompt_erase": True,
        "new_install_improv_wait_time": 0,
        "builds": [{"chipFamily": "ESP32", "parts": [
            {"path": "rustbridge-merged.bin", "offset": 0}
        ]}],
    }
    (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    (args.output / "SHA256SUMS").write_text(
        hashlib.sha256(image).hexdigest() + "  rustbridge-merged.bin\n"
    )
    print("Private installer packaged. Serve on loopback only; do not upload.")

if __name__ == "__main__":
    main()
