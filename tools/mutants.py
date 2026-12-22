"""Plants one mistake at a time in a copy of the port and checks that the
comparison finds it. A mistake that is missed is a blind spot of the tests.

    python3 tools/mutants.py <mutants.json> [--part I/N] [--only TEXT] [--json FILE]

Paths in the file are relative to it, except `wasm` and the files with mistakes,
which are relative to `contract`. `--part 1/2` and `--part 2/2` can run side by
side. Exit code 1 means that something was
missed, or that a harmless rewrite was reported.
"""
import argparse
import json
import shutil
import subprocess
import tempfile
from pathlib import Path


def planted(text, old, new, occurrence):
    at = -1
    for _ in range(occurrence + 1):
        at = text.find(old, at + 1)
        if at < 0:
            raise SystemExit(f"mistake no longer applies: {old!r}")
    return text[:at] + new + text[at + len(old):]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("config", type=Path)
    parser.add_argument("--part", default="1/1")
    parser.add_argument("--only", default="", help="text in the name of the mistake")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    home = args.config.resolve().parent
    config = json.loads(args.config.read_text())
    contract = home / config["contract"]
    part, parts = map(int, args.part.split("/"))
    # Rewrites that change nothing, which the comparison has to leave alone.
    harmless = {m[0] for m in config.get("harmless", [])}
    every = config["mutants"] + config.get("harmless", [])
    flag, mark = config.get("wasm_flag", ["--wasm"]), config.get("mark", "MISMATCH ")
    for _, file, old, new, occurrence in every:
        planted((contract / file).read_text(), old, new, occurrence)
    chosen = [m for m in every if args.only in m[0]][part - 1::parts]
    compare = [home / config["compare"][0], *config["compare"][1:]]
    build = ["stellar", "contract", "build", *config.get("build", [])]

    results = []
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / "work"
        shutil.copytree(contract, work, ignore=shutil.ignore_patterns("target", ".git"))
        for name, file, old, new, occurrence in chosen:
            original = (work / file).read_text()
            (work / file).write_text(planted(original, old, new, occurrence))
            built = subprocess.run(build, cwd=work, capture_output=True, text=True)
            (work / file).write_text(original)
            if built.returncode != 0:
                raise SystemExit(f"{name}: does not compile\n{built.stderr}")
            run = subprocess.run(
                [*compare, *flag, work / config["wasm"]], cwd=home, capture_output=True, text=True
            )
            if run.returncode not in (0, 1) or (run.returncode == 1 and mark not in run.stdout):
                raise SystemExit(f"{name}: comparison crashed\n{run.stderr}")
            found = run.returncode == 1
            by = next((l.partition(mark)[2] for l in run.stdout.splitlines() if mark in l), "")
            results.append({"mistake": name, "harmless": name in harmless, "found": found, "by": by})
            word = ("ALARM " if found else "quiet ") if name in harmless else ("found " if found else "MISSED")
            print(f"{word}  {name}  {by}", flush=True)
    real = [r for r in results if not r["harmless"]]
    missed = [r for r in real if not r["found"]]
    alarms = [r for r in results if r["harmless"] and r["found"]]
    print(f"\n{len(real) - len(missed)} of {len(real)} planted mistakes found")
    if len(real) < len(results):
        print(f"{len(alarms)} false alarms on {len(results) - len(real)} harmless rewrites")
    if args.json:
        args.json.write_text(json.dumps(results, indent=1) + "\n")
    raise SystemExit(1 if missed or alarms else 0)


if __name__ == "__main__":
    main()
