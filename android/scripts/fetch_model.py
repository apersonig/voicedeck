#!/usr/bin/env python3
"""Download the small English Vosk speech model into the app's assets.

Run once from the android/ folder:  python scripts/fetch_model.py
The model (about 40 MB) is bundled in the APK so the phone never needs the
network for speech recognition.
"""
import io
import pathlib
import shutil
import urllib.request
import zipfile

URL = "https://alphacephei.com/vosk/models/vosk-model-small-en-us-0.15.zip"
DEST = pathlib.Path(__file__).resolve().parent.parent / "app" / "src" / "main" / "assets" / "model"


def main() -> None:
    print(f"Downloading {URL} ...")
    data = urllib.request.urlopen(URL).read()
    if DEST.exists():
        shutil.rmtree(DEST)
    DEST.mkdir(parents=True)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        for info in z.infolist():
            parts = pathlib.PurePosixPath(info.filename).parts[1:]  # drop the top folder
            if not parts:
                continue
            target = DEST.joinpath(*parts)
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(z.read(info))
    print(f"Model installed in {DEST}")


if __name__ == "__main__":
    main()
