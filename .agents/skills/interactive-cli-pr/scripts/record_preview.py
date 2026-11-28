# /// script
# requires-python = ">=3.10"
# dependencies = ["Pillow==13.0.0", "pyte==0.8.2"]
# ///
"""Record an interactive cfspeedtest run against a local fixture as a GIF."""

import argparse
import errno
import fcntl
import os
import pty
import select
import struct
import subprocess
import termios
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import pairwise
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import pyte
from PIL import Image, ImageDraw, ImageFont

SIZES = {
    "100k": 100_000,
    "1m": 1_000_000,
    "10m": 10_000_000,
    "25m": 25_000_000,
    "100m": 100_000_000,
}
DEFAULT_LATENCY = 25
DEFAULT_SAMPLES = 10
BLOCK = b"0" * (1024 * 1024)


class Fixture(ThreadingHTTPServer):
    def __init__(self, scenario):
        super().__init__(("127.0.0.1", 0), Handler)
        self.scenario = scenario
        self.downloads = Counter()
        self.uploads = Counter()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def respond(self, size, *, status=200, headers=()):
        self.send_response(status)
        self.send_header("Content-Length", str(size))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()

    def do_GET(self):
        if self.path == "/cdn-cgi/trace":
            # Deliberately use placeholders that pass the CLI's two- and three-letter checks.
            body = b"ip=127.0.0.1\ncolo=XXX\nloc=XX\n"
            self.respond(len(body))
            self.wfile.write(body)
            return
        url = urlsplit(self.path)
        if url.path != "/__down":
            self.send_error(404)
            return
        size = int(parse_qs(url.query)["bytes"][0])
        self.server.downloads[size] += 1
        attempt = self.server.downloads[size]
        if size == 0:
            time.sleep(0.062)
            self.respond(0, headers=[("Server-Timing", 'cfL4;desc="?rtt=18000"')])
            return
        time.sleep(0.108 + 0.008 * (attempt % 4))
        if size == SIZES["100k"] and attempt == 3:
            if self.server.scenario == "retry":
                self.respond(0, status=429, headers=[("Retry-After", "2")])
                return
            if self.server.scenario == "partial":
                self.respond(0, status=403)
                return
        self.respond(size)
        whole, rest = divmod(size, len(BLOCK))
        for _ in range(whole):
            self.wfile.write(BLOCK)
        if rest:
            self.wfile.write(BLOCK[:rest])

    def do_POST(self):
        if self.path != "/__up":
            self.send_error(404)
            return
        size = int(self.headers["Content-Length"])
        self.server.uploads[size] += 1
        remaining = size
        while remaining:
            chunk = self.rfile.read(min(remaining, len(BLOCK)))
            if not chunk:
                return
            remaining -= len(chunk)
        time.sleep(0.110 + 0.008 * (self.server.uploads[size] % 4))
        self.respond(0)


def capture(command, prompt, columns, rows):
    screen = pyte.Screen(columns, rows)
    stream = pyte.ByteStream(screen)
    stream.feed(prompt.encode())
    master, slave = pty.openpty()
    env = {
        **os.environ,
        "TERM": "xterm-256color",
        "RUST_LOG": "off",
        "NO_PROXY": "*",
        "no_proxy": "*",
    }
    try:
        try:
            fcntl.ioctl(
                slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0)
            )
            child = subprocess.Popen(
                command, stdin=subprocess.DEVNULL, stdout=slave, stderr=slave, env=env
            )
        finally:
            os.close(slave)
        try:
            frames = []
            start = time.monotonic()
            while time.monotonic() - start < 90:
                if not select.select([master], [], [], 0.5)[0]:
                    continue
                try:
                    data = os.read(master, 65536)
                except OSError as err:
                    if err.errno != errno.EIO:  # Linux PTY EOF
                        raise
                    break
                if not data:  # macOS PTY EOF
                    break
                stream.feed(data)
                state = tuple(line.rstrip() for line in screen.display)
                if not frames or frames[-1][1] != state:
                    frames.append((time.monotonic() - start, state))
            else:
                raise RuntimeError("CLI did not finish within 90 seconds")
            return child.wait(timeout=3), frames
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    finally:
        os.close(master)


def verify(server, max_size, exit_code, final):
    expected_exit = 3 if server.scenario == "partial" else 0
    downloads = {size: DEFAULT_SAMPLES for size in SIZES.values() if size <= max_size}
    uploads = downloads.copy()
    downloads[0] = DEFAULT_LATENCY
    if server.scenario == "partial":
        downloads[SIZES["100k"]] = 3
    elif server.scenario == "retry":
        downloads[SIZES["100k"]] += 1
    if (exit_code, server.downloads, server.uploads) != (
        expected_exit,
        downloads,
        uploads,
    ):
        raise RuntimeError(
            f"Unexpected run (exit {exit_code}, downloads {dict(server.downloads)}, "
            f"uploads {dict(server.uploads)}). Check the fixture and the CLI defaults.\n"
            + "\n".join(final).rstrip()
        )


def load_font(path):
    candidates = (
        [path]
        if path
        else [
            "/System/Library/Fonts/Menlo.ttc",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ]
    )
    for candidate in candidates:
        if Path(candidate).is_file():
            return ImageFont.truetype(candidate, 14)
    raise RuntimeError(
        "No monospace font found. Pass --font or install DejaVu Sans Mono."
    )


def save_preview(args, frames, font):
    # Skip screen states caused by split reads of one redraw.
    frames = [
        frame
        for frame, following in pairwise(frames)
        if following[0] - frame[0] >= 0.03
    ] + frames[-1:]
    if args.start_at:
        first = next(
            (
                i
                for i, (_, state) in enumerate(frames)
                if any(args.start_at in line for line in state)
            ),
            None,
        )
        if first is None:
            raise RuntimeError(f"Never saw {args.start_at!r} on screen")
        frames = frames[first:]

    width = round(args.columns * font.getlength("M")) + 32
    height = args.rows * 19 + 67

    def render(state):
        image = Image.new("RGB", (width, height), "#10151c")
        draw = ImageDraw.Draw(image)
        draw.rectangle((0, 0, width, 34), fill="#222a35")
        draw.line((0, 34, width, 34), fill="#323d4b")
        for i, color in enumerate(("#f7768e", "#e0af68", "#9ece6a")):
            x = 16 + 15 * i
            draw.ellipse((x, 13, x + 8, 21), fill=color)
        draw.text(
            (width // 2, 17),
            "cfspeedtest · terminal preview",
            font=font,
            fill="#bdc9d6",
            anchor="mm",
        )
        for i, line in enumerate(state):
            color = "#a1bee3" if line.startswith(("$ ", "    --disable")) else "#dce7f3"
            draw.text((16, 51 + i * 19), line, font=font, fill=color)
        return image

    images = [render(state) for _, state in frames]
    durations = [max(80, round((b[0] - a[0]) * 1000)) for a, b in pairwise(frames)] + [
        3400
    ]
    images[0].save(
        args.output,
        save_all=True,
        append_images=images[1:],
        duration=durations,
        optimize=True,
        loop=0,
    )
    if args.last_frame:
        images[-1].save(args.last_frame)
    print(
        f"{args.output}: {len(images)} frames, {sum(durations) / 1000:.1f} seconds, {width}x{height}"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/cfspeedtest"))
    parser.add_argument("--output", type=Path, required=True, help="Output GIF path")
    parser.add_argument(
        "--last-frame", type=Path, help="Optional still image of the final output"
    )
    parser.add_argument(
        "--scenario", choices=("clean", "retry", "partial"), default="clean"
    )
    parser.add_argument("--max-payload-size", choices=tuple(SIZES), default="100m")
    parser.add_argument("--columns", type=int, default=100)
    parser.add_argument("--rows", type=int, default=27)
    parser.add_argument("--font", type=Path)
    parser.add_argument(
        "--start-at", help="Start at the first stable frame containing this text"
    )
    args = parser.parse_args()
    if not args.binary.is_file():
        parser.error(f"{args.binary} not found. Build the PR checkout first.")
    if not 1 <= args.columns <= 240 or not 1 <= args.rows <= 80:
        parser.error("Use a viewport between 1x1 and 240x80")

    font = load_font(args.font)
    with Fixture(args.scenario) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}"
            flags = [
                "--max-payload-size",
                args.max_payload_size,
                "--disable-dynamic-max-payload-size",
                "--server",
                url,
            ]
            prompt = f"$ cfspeedtest --max-payload-size {args.max_payload_size} \\\r\n    --disable-dynamic-max-payload-size --server {url}\r\n"
            code, frames = capture(
                [str(args.binary.resolve()), *flags], prompt, args.columns, args.rows
            )
            if not frames:
                raise RuntimeError("The CLI produced no output")
            verify(server, SIZES[args.max_payload_size], code, frames[-1][1])
        finally:
            server.shutdown()
            thread.join()
    save_preview(args, frames, font)


if __name__ == "__main__":
    main()
