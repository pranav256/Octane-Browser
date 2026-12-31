"""Render the approved SVG assets with an installed build-time browser."""

import argparse
import base64
import html
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parent.parent
SIZES = (16, 24, 32, 48, 64, 128, 256)


def png_size(data):
    if len(data) < 24 or data[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR":
        raise ValueError("The renderer did not return a PNG")
    return struct.unpack(">II", data[16:24])


def icon_bytes(images):
    if tuple(size for size, _ in images) != SIZES:
        raise ValueError("Expected all seven Windows icon sizes")
    offset = 6 + 16 * len(images)
    directory = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    for size, image in images:
        if png_size(image) != (size, size):
            raise ValueError("Icon dimensions do not match the directory")
        directory.extend(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(image), offset))
        offset += len(image)
    return directory + b"".join(image for _, image in images)


def installed_browser():
    for root in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)"), os.environ.get("LOCALAPPDATA")):
        if root:
            for suffix in ("Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe", "BraveSoftware/Brave-Browser/Application/brave.exe"):
                path = Path(root) / suffix
                if path.is_file():
                    return path
    raise FileNotFoundError("Pass --browser with an installed Chromium-family browser executable")


def render(browser):
    # shortcut: selects the approved theme rule; update this selector if the SVG CSS changes.
    sources = [base64.b64encode((ROOT / "resources" / name).read_text(encoding="utf-8")
               .replace("@media(prefers-color-scheme:dark)", "@media not all").encode("utf-8"))
               .decode("ascii") for name in ("volteia-logo.svg", "volteia-wordmark.svg")]
    page = """<!doctype html><html style="color-scheme:light"><meta charset="utf-8"><body>
<script>
const sources = SOURCES;
async function raster(source, width, height, inset = 1) {
    const image = new Image();
    image.src = 'data:image/svg+xml;base64,' + source;
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = width; canvas.height = height;
    const context = canvas.getContext('2d');
    // A fixed native icon needs a contrasting canvas on both taskbar appearances.
    context.fillStyle = '#f0f4f8'; context.fillRect(0, 0, width, height);
    const scale = Math.min(width / image.naturalWidth, height / image.naturalHeight) * inset;
    const w = image.naturalWidth * scale, h = image.naturalHeight * scale;
    context.drawImage(image, (width - w) / 2, (height - h) / 2, w, h);
    const pixels = context.getImageData(0, 0, width, height).data;
    let darkPixels = 0;
    for (let i = 0; i < pixels.length; i += 4) {
        if (pixels[i] < 96 && pixels[i + 1] < 96 && pixels[i + 2] < 96) darkPixels++;
    }
    if (!darkPixels) throw new Error('The SVG did not render in its original light color scheme');
    return canvas.toDataURL('image/png').split(',')[1];
}
(async () => {
    const result = {};
    for (const size of [16,24,32,48,64,128,256]) result[size] = await raster(sources[0], size, size);
    result.social = await raster(sources[1], 1280, 640, .8);
    return result;
})().catch(error => ({error:String(error)})).then(result => {
    const output = document.createElement('pre'); output.id = 'assets';
    output.textContent = JSON.stringify(result); document.body.replaceChildren(output);
});
</script></body></html>""".replace("SOURCES", json.dumps(sources))
    with tempfile.TemporaryDirectory(prefix="volteia-icons-") as temporary:
        folder = Path(temporary)
        source = folder / "render.html"
        source.write_text(page, encoding="utf-8")
        result = subprocess.run(
            [str(browser), "--headless", "--no-first-run", "--no-default-browser-check",
             "--disable-background-networking", "--force-color-profile=srgb",
             f"--user-data-dir={folder / 'profile'}", "--dump-dom",
             "--virtual-time-budget=10000", source.as_uri()],
            check=True, capture_output=True, text=True, encoding="utf-8", timeout=60,
        )
        match = re.search(r'<pre id="assets">(.*?)</pre>', result.stdout, re.DOTALL)
        if not match:
            raise RuntimeError("The installed browser did not finish rendering the SVG assets")
        images = json.loads(html.unescape(match[1]))
        if "error" in images:
            raise RuntimeError(images["error"])
        return {key: base64.b64decode(value, validate=True) for key, value in images.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", type=Path, help="Installed build-time SVG renderer executable")
    args = parser.parse_args()
    rendered = render(args.browser or installed_browser())
    images = [(size, rendered[str(size)]) for size in SIZES]
    icon = icon_bytes(images)
    if png_size(rendered["social"]) != (1280, 640) or len(rendered["social"]) >= 1024 * 1024:
        raise ValueError("Social preview must be 1280 by 640 pixels and below 1 MiB")
    for name, data in (("volteia.ico", icon), ("volteia-logo.png", images[-1][1]),
                       ("volteia-social.png", rendered["social"])):
        (ROOT / "resources" / name).write_bytes(data)
        print(f"Built {name}, {len(data)} bytes")


if __name__ == "__main__":
    main()
