"""Make a Basalt install stop writing its engine log once the model is loaded.

Basalt's engine.log gets a line per request (time, token counts). The fleet keeps
no record of users' requests, so from READY on nothing more is written; each load of a
model is still logged. Run with the install folder as the argument, again after every
Basalt upgrade; it is idempotent. Knows Basalt 0.7.3, 0.8.0 and 0.10.0.
"""
import pathlib
import sys

engine = pathlib.Path(sys.argv[1]) / "serve" / "engine"
process, lines = engine / "process.py", engine / "process_lines.py"
new_layout = lines.exists()  # since 0.8.0
writers = lines if new_layout else process
flag = "process_lines._FLEET_READY" if new_layout else "_FLEET_READY"

edits = [
    (writers, "def log_unparsed(line: str, log) -> None:\n",
     "_FLEET_READY = [False]   # fleet: set while a model is loaded; no log lines then\n\n\n"
     "def log_unparsed(line: str, log) -> None:\n"),
    (writers, "    if line.startswith(PROTOCOL_LINES) or not line.strip()",
     "    if _FLEET_READY[0] or line.startswith(PROTOCOL_LINES) or not line.strip()"),
    (writers, "    def write(line: str) -> None:\n        try:\n            log.write(time.strftime(STAMP_FORMAT) + line)",
     "    def write(line: str) -> None:\n        if _FLEET_READY[0]:\n            return\n        try:\n"
     "            log.write(time.strftime(STAMP_FORMAT) + line)"),
]
if new_layout:
    edits += [
        (process, "from serve.engine.process_lines import (",
         "from serve.engine import process_lines\nfrom serve.engine.process_lines import ("),
    ]
    if "        self.unloaded = lazy\n" in process.read_text(encoding="utf-8"):  # since 0.10.0
        edits += [
            (process, "        self.unloaded = lazy\n", f"        self.unloaded = lazy\n        {flag}[0] = False\n"),
            (process, "            self.ended = False\n            self.pump = ",
             f"            self.ended = False\n            {flag}[0] = True\n            self.pump = "),
        ]
    else:
        edits += [
            (process, "        self.unloaded = False            # `ended` stays True until READY\n",
             f"        self.unloaded = False\n        {flag}[0] = False\n"),
            (process, "        self.ended = False                              # READY: alive from here\n",
             f"        self.ended = False\n        {flag}[0] = True\n"),
        ]
else:
    edits.append((process, '                if line.startswith("READY"):\n                    done = True\n',
                  f'                if line.startswith("READY"):\n                    done = True\n                    {flag}[0] = True\n'))

text = {p: p.read_text(encoding="utf-8") for p in {writers, process}}
if "_FLEET_READY" in text[writers]:
    print("already patched")
    sys.exit(0)
for path, old, new in edits:
    if text[path].count(old) != 1:
        sys.exit(f"this Basalt version differs; not patched: {old[:60]!r}")
    text[path] = text[path].replace(old, new)
for path, source in text.items():
    compile(source, str(path), "exec")
for path in (process, writers):  # the one that is checked above goes last
    path.write_text(text[path], encoding="utf-8", newline="\n")
print("patched", engine)
