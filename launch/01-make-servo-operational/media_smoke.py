"""Test local Windows playback in a disposable profile with filtering off.

Generate the input with ffmpeg -f lavfi -i testsrc2=size=160x96:rate=12 -t 3
-an -c:v libvpx -b:v 120k -g 12 test.webm. Only the fixture process tree is
terminated after data collection. This test cannot qualify normal shutdown.
"""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

PAGE = b"""<!doctype html><title>Local media check</title>
<body><output id="result">Waiting</output><video muted playsinline preload="auto"></video>
<script>
const v = document.querySelector('video');
const ctx = document.createElement('canvas').getContext('2d');
const gl = document.createElement('canvas').getContext('webgl');
let webgl = false;
if (gl) {
  gl.clearColor(1,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
  const pixel=new Uint8Array(4); gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
  webgl = pixel.join() === '255,0,0,255';
}
let samples = [], done = false;
function report(status) {
  if(done) return;
  done=true;
  const data = {status, webgl, samples, width:v.videoWidth,height:v.videoHeight,
    current:v.currentTime,ready:v.readyState,muted:v.muted,error:v.error && v.error.code};
  document.querySelector('output').textContent=JSON.stringify(data);
  fetch('/result?data='+encodeURIComponent(JSON.stringify(data)));
}
v.muted=true;
v.onerror=()=>report('media-error');
v.src='/clip.webm';
setInterval(()=>{
  if(done || v.paused || v.readyState<2 || v.videoWidth===0 || v.error || !v.muted) return;
  if(samples.length && v.currentTime-samples[samples.length-1][0]<0.45) return;
  let sum=null;
  try {
    ctx.drawImage(v,0,0,32,24);
    const pixels=ctx.getImageData(0,0,32,24).data;
    sum=pixels.reduce((s,x,i)=>(s+x*(i+1))>>>0,0);
  } catch(e) {}
  samples.push([v.currentTime,sum]);
  if(samples.length>=3) report('advanced');
},80);
setTimeout(()=>report('stalled'),8500);
v.play().catch(e=>report('play-'+e.name));
</script>"""


def probe(exe, clip, output):
    exe = exe.resolve(strict=True)
    data = clip.read_bytes()
    if output.exists():
        raise FileExistsError(output)
    if exe.name.lower() not in {"servoshell.exe", "volteia-browser.exe"}:
        raise ValueError("Expected Servo or Volteia")
    event = threading.Event()
    report = {
        "executable": exe.name,
        "sha256": hashlib.sha256(exe.read_bytes()).hexdigest(),
        "clip": hashlib.sha256(data).hexdigest(),
        "requests": [],
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            url = urlsplit(self.path)
            report["requests"].append(url.path[:32])
            if url.path == "/":
                payload, mime = PAGE, "text/html"
            elif url.path == "/clip.webm":
                payload, mime = data, "video/webm"
            elif url.path == "/result":
                report["page"] = json.loads(parse_qs(url.query)["data"][0])
                payload, mime = b"ok", "text/plain"
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            if url.path == "/result":
                event.set()

    with (
        tempfile.TemporaryDirectory(prefix="volteia-video-") as directory,
        ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http,
    ):
        work = Path(directory)
        threading.Thread(target=http.serve_forever, daemon=True).start()
        profile = work / "profile"
        env = {
            k: v
            for k, v in os.environ.items()
            if k.upper()
            in (
                "SYSTEMROOT",
                "WINDIR",
                "TEMP",
                "TMP",
                "USERPROFILE",
                "LOCALAPPDATA",
                "APPDATA",
                "COMSPEC",
                "SYSTEMDRIVE",
            )
        }
        env.update(
            PATH=os.environ["SystemRoot"] + "\\System32;" + os.environ["SystemRoot"],
            VOLTEIA_PROFILE_DIR=str(profile),
            GST_REGISTRY=str(work / "registry.bin"),
            GST_PLUGIN_SYSTEM_PATH_1_0="",
            GST_PLUGIN_PATH_1_0="",
            RUST_LOG="servo=warn,servo_media_gstreamer=warn",
        )
        url = f"http://127.0.0.1:{http.server_port}/"
        shell = exe.name.lower() == "servoshell.exe"
        if not shell:
            profile.mkdir()
            (profile / "profile.json").write_text(
                json.dumps({"version": 1, "settings": {"protection": False}})
            )
            report["protection"] = "disabled in isolated loopback fixture"
        args = (
            [
                "--headless",
                "--hard-fail",
                "--multiprocess",
                "--temporary-storage",
                "--config-dir=" + str(profile),
            ]
            if shell
            else []
        )
        with (work / "diagnostics").open("wb") as log:
            child = subprocess.Popen(
                [exe, *args, url],
                cwd=work,
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
            )
            try:
                for _ in range(150):
                    if event.wait(0.1) or child.poll() is not None:
                        break
                report["early_exit"] = child.poll()
            finally:
                if child.poll() is None:
                    stop = subprocess.run(
                        ["taskkill.exe", "/PID", str(child.pid), "/T", "/F"],
                        capture_output=True,
                        check=False,
                        timeout=10,
                    )
                    report["forced_shutdown"] = True
                    report["stop_exit"] = stop.returncode
                    child.wait(timeout=5)
                report["exit"] = child.returncode
                http.shutdown()
        for _ in range(60):
            try:
                (work / "diagnostics").rename(work / "complete.log")
                break
            except PermissionError:
                time.sleep(0.1)
        text = (work / "complete.log").read_text(encoding="utf8", errors="replace")
        report["diagnostics"] = text[-950:]
        page = report.get("page", {})
        samples = page.get("samples", [])
        report["playback"] = bool(
            page.get("status") == "advanced"
            and page.get("muted")
            and page.get("width") == 160
            and page.get("height") == 96
            and not page.get("error")
            and len(samples) == 3
            and samples[0][0] < samples[1][0] < samples[2][0]
            and samples[-1][0] - samples[0][0] >= 0.89
            and len({x[1] for x in samples if x[1] is not None}) >= 2
            and report.get("stop_exit") == 0
            and "/clip.webm" in report["requests"]
            and "Error initializing GStreamer" not in text
        )
        with output.open("x", encoding="utf8") as out:
            json.dump(report, out, indent=2)
        print(json.dumps(report))
        return report["playback"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument(
        "clip", type=Path, help="Silent VP8 WebM at 160x96, at least 3 seconds"
    )
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    raise SystemExit(0 if probe(args.exe, args.clip, args.output) else 1)
