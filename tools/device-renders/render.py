"""Renders the device images of the app from the SDF scenes in scenes/.

    python tools/device-renders/render.py ram gpu          # final quality, written to assets/
    python tools/device-renders/render.py ram --draft out  # quick preview as PNG in out/

The path tracer runs on the GPU in a headless Edge; needs numpy and Pillow.
"""
import argparse, json, re, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parents[1] / "crates/opengear-app/assets"
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
result, finished = {}, threading.Event()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        f = (HERE / self.path.split("?")[0].lstrip("/")).resolve()
        ok = f.is_file() and HERE in f.parents
        self.send_response(200 if ok else 404)
        self.send_header("Content-Type", "text/html; charset=utf-8" if f.suffix == ".html" else "text/plain")
        self.end_headers()
        self.wfile.write(f.read_bytes() if ok else b"")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.end_headers()
        if self.path == "/log":
            print("  ", body.decode())
            return
        result[self.path] = body
        finished.set()


def develop(raw, w, h, spp, exposure):
    """Linear samples -> straight-alpha sRGB image, filmic curve."""
    a = np.frombuffer(raw, np.float32).reshape(h, w, 4)[::-1] / spp
    a = a.reshape(h // 2, 2, w // 2, 2, 4).mean((1, 3))
    alpha = np.clip(a[..., 3:], 0, 1)
    c = a[..., :3] / np.maximum(alpha, 1e-4) * exposure
    c = np.clip(c * (2.51 * c + 0.03) / (c * (2.43 * c + 0.59) + 0.14), 0, 1)
    c = np.where(c <= 0.0031308, c * 12.92, 1.055 * c ** (1 / 2.4) - 0.055)
    img = Image.fromarray((np.concatenate([c, alpha], 2) * 255 + 0.5).astype(np.uint8), "RGBA")
    # Same optical margin for every device.
    x0, y0, x1, y1 = img.getchannel("A").getbbox()
    m = round(0.03 * max(x1 - x0, y1 - y0))
    return img.crop((x0 - m, y0 - m, x1 + m, y1 + m))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("scenes", nargs="+")
    ap.add_argument("--draft", metavar="DIR")
    ap.add_argument("--spp", type=int)
    args = ap.parse_args()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    for name in args.scenes:
        cfg = json.loads(re.search(r"^// camera (.+)$", (HERE / f"scenes/{name}.glsl").read_text("utf-8"), re.M)[1])
        w, h = (2 * v for v in cfg["size"])
        spp = args.spp or (200 if args.draft else 1500)
        finished.clear(), result.clear()
        start = time.time()
        print(name)
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
            edge = subprocess.Popen([EDGE, "--headless=new", "--use-gl=angle", "--use-angle=vulkan", "--enable-features=Vulkan", "--ignore-gpu-blocklist", "--no-first-run",
                                     f"--user-data-dir={profile}",
                                     f"http://127.0.0.1:{server.server_port}/render.html?scene={name}&spp={spp}&w={w}&h={h}"],
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            done = finished.wait(400)
            edge.terminate()
            edge.wait()
        if not done or "/fail" in result:
            sys.exit(f"{name}: " + result.get("/fail", b"timeout").decode()[:3000])
        img = develop(result["/done"], w, h, spp, cfg.get("exposure", 1.0))
        if args.draft:
            Path(args.draft).mkdir(parents=True, exist_ok=True)
            img.save(Path(args.draft) / f"{name}.png")
        else:
            img.save(ASSETS / f"{name}.webp", quality=90, method=6)
        print(f"   {img.width}x{img.height}, {time.time() - start:.0f} s")


if __name__ == "__main__":
    main()
