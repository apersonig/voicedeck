"""Keeps JarvisLuxTTS loaded so VoiceDeck can speak without a slow start each time.

Usage (from any folder):
    python jarvis_tts_server.py C:\\path\\to\\JarvisLuxTTS

It listens on 127.0.0.1 only. VoiceDeck's tts_command sends the text to it; see the README.
"""
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(os.environ.get("VOICEDECK_TTS_PORT", "8770"))
MAX_BYTES = 500

if len(sys.argv) != 2 or not os.path.isdir(sys.argv[1]):
    sys.exit("Give the path of the JarvisLuxTTS folder, e.g. python jarvis_tts_server.py C:\\tts\\JarvisLuxTTS")

# The repo imports its own "audio" package and may load files relative to its folder.
repo = os.path.abspath(sys.argv[1])
os.chdir(repo)
sys.path.insert(0, repo)

from audio import StreamJarvisTTS  # noqa: E402  (provided by the JarvisLuxTTS repo)

print("Loading the voice model, this can take a while...", flush=True)
tts = StreamJarvisTTS()
lock = threading.Lock()  # one sentence at a time
print(f"Ready on http://127.0.0.1:{PORT}/speak", flush=True)


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/speak":
            self.send_error(404)
            return
        size = min(int(self.headers.get("Content-Length") or 0), MAX_BYTES)
        text = self.rfile.read(size).decode("utf-8", errors="ignore").strip()
        if not text:
            self.send_error(400, "no text")
            return
        try:
            with lock:
                tts.speak(text)  # plays the audio and returns when it has finished
        except Exception as e:  # report it to VoiceDeck instead of dying
            print("speak failed:", e, flush=True)
            self.send_error(500, str(e)[:100])
            return
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
