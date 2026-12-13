"""Stamps a release version (from the git tag) into the desktop app files."""
import json
import re
import sys

version = sys.argv[1]
conf = "desktop/app/src-tauri/tauri.conf.json"
data = json.load(open(conf))
data["version"] = version
json.dump(data, open(conf, "w"), indent=2)

cargo = "desktop/app/src-tauri/Cargo.toml"
text = open(cargo).read()
text = re.sub(r'(?m)^version = "[^"]*"', f'version = "{version}"', text, count=1)
open(cargo, "w").write(text)
print("version set to", version)
