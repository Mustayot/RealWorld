"""Compare ordinary Cargo and nextest regression inventories and outcomes."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import time
import xml.etree.ElementTree as ET


def run(command, name, timeout, *, merge=True):
    log = OUTPUT / (name + ".log")
    err = OUTPUT / (name + ".stderr.log")
    print(f"START {name}: {subprocess.list2cmdline(command)}", flush=True)
    start = time.monotonic()
    timed_out = False
    cleanup_error = None
    with log.open("wb") as stdout, err.open("wb") as stderr:
        process = subprocess.Popen(
            command,
            stdout=stdout,
            stderr=subprocess.STDOUT if merge else stderr,
            start_new_session=os.name != "nt",
            env=ENV,
        )
        try:
            code = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            try:
                if os.name == "nt":
                    tree = subprocess.run(
                        ["taskkill", "/T", "/F", "/PID", str(process.pid)],
                        timeout=30,
                        stdout=stderr,
                        stderr=subprocess.STDOUT,
                        check=False,
                    )
                    if tree.returncode != 0:
                        cleanup_error = f"taskkill exited {tree.returncode}"
                else:
                    os.killpg(process.pid, signal.SIGKILL)
            except (OSError, subprocess.TimeoutExpired) as error:
                cleanup_error = str(error)
            try:
                if process.poll() is None:
                    process.kill()
                code = process.wait(timeout=30)
            except (OSError, subprocess.TimeoutExpired) as error:
                code = process.poll()
                cleanup_error = "; ".join(filter(None, (cleanup_error, str(error))))
    record = {
        "name": name,
        "command": command,
        "seconds": round(time.monotonic() - start, 3),
        "exit_code": code,
        "timeout": timed_out,
        "cleanup_error": cleanup_error,
    }
    RECORDS.append(record)
    (OUTPUT / "measurements.json").write_text(
        json.dumps({"environment": METADATA, "commands": RECORDS}, indent=2),
        encoding="utf-8",
    )
    print(json.dumps(record), flush=True)
    if code != 0 or timed_out:
        print(log.read_text(encoding="utf-8", errors="replace")[-16000:], flush=True)
        if not merge or cleanup_error:
            print(err.read_text(encoding="utf-8", errors="replace")[-4000:], flush=True)
        raise RuntimeError(f"{name} failed; see saved logs")
    return log.read_text(encoding="utf-8", errors="replace")


def list_tests(path, name, ignored=False):
    args = [path, "--list", "--format", "terse"]
    if ignored:
        args.append("--ignored")
    return {
        line[:-6] for line in run(args, name, 60).splitlines()
        if line.endswith(": test")
    }


def cargo_inventory(build):
    binaries = {}
    for line in build.splitlines():
        try:
            artifact = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (
            artifact.get("reason") == "compiler-artifact"
            and artifact.get("profile", {}).get("test")
            and artifact.get("executable")
        ):
            target = artifact["target"]
            key = (target["kind"][0], target["name"])
            if key in binaries:
                raise RuntimeError(f"duplicate Cargo binary: {key}")
            binaries[key] = artifact["executable"]
    if not binaries:
        raise RuntimeError("Cargo did not emit test binaries")
    inventory = {}
    paths = {}
    for index, (key, path) in enumerate(sorted(binaries.items())):
        all_tests = list_tests(path, f"cargo-list-{index}")
        ignored = list_tests(path, f"cargo-ignored-{index}", ignored=True)
        if not ignored <= all_tests:
            raise RuntimeError(f"invalid ignored inventory: {key}")
        inventory[key] = {name: name in ignored for name in all_tests}
        paths[Path(path).name] = key
    return inventory, paths


def nextest_inventory(listing):
    suites = json.loads(listing)["rust-suites"]
    inventory = {}
    identifiers = {}
    for binary_id, suite in suites.items():
        if suite["status"] != "listed":
            raise RuntimeError(f"unlisted nextest binary: {binary_id}")
        key = (suite["kind"], suite["binary-name"])
        if key in inventory:
            raise RuntimeError(f"duplicate nextest binary: {key}")
        identifiers[binary_id] = key
        inventory[key] = {
            name: case["ignored"] for name, case in suite["testcases"].items()
        }
    return inventory, identifiers


def expected_outcomes(inventory):
    return {
        (key, name): "ignored" if ignored else "ok"
        for key, tests in inventory.items()
        for name, ignored in tests.items()
    }


def cargo_outcomes(log, paths):
    results = {}
    key = None
    for line in log.splitlines():
        header = re.search(r"^\s*Running .+ \((.+)\)\s*$", line)
        if header:
            key = paths.get(Path(header.group(1)).name)
            if key is None:
                raise RuntimeError(f"unknown Cargo test binary: {line}")
            continue
        match = re.match(r"^test (.+) \.\.\. (ok|ignored|FAILED)(?:,.*)?$", line)
        if match:
            if key is None:
                raise RuntimeError(f"unbound Cargo outcome: {line}")
            identity = (key, match.group(1))
            if identity in results:
                raise RuntimeError(f"duplicate Cargo outcome: {identity}")
            results[identity] = match.group(2)
    return results


def junit_outcomes(report, identifiers):
    results = {}
    for suite in ET.parse(report).getroot().iter("testsuite"):
        key = identifiers[suite.attrib["name"]]
        for case in suite.findall("testcase"):
            identity = (key, case.attrib["name"])
            if identity in results:
                raise RuntimeError(f"duplicate nextest outcome: {identity}")
            if case.find("skipped") is not None:
                status = "ignored"
            elif case.find("failure") is not None or case.find("error") is not None:
                status = "FAILED"
            else:
                status = "ok"
            results[identity] = status
    return results


def require_equal(expected, actual, name):
    if expected == actual:
        return
    missing = sorted(str(key) for key in expected.keys() - actual.keys())
    extra = sorted(str(key) for key in actual.keys() - expected.keys())
    different = sorted(
        str(key) for key in expected.keys() & actual.keys()
        if expected[key] != actual[key]
    )
    raise RuntimeError(
        f"{name} mismatch; missing={missing}; extra={extra}; different={different}"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--features", default="")
    parser.add_argument("--opt-level", choices=["0", "1", "2", "3"], required=True)
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--repeats", type=int, choices=[1, 2, 3], default=1)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    global OUTPUT, ENV, METADATA, RECORDS
    OUTPUT = args.output.resolve()
    OUTPUT.mkdir(parents=True, exist_ok=False)
    ENV = dict(os.environ)
    ENV.update(
        CARGO_PROFILE_TEST_OPT_LEVEL=args.opt_level,
        CARGO_PROFILE_TEST_DEBUG_ASSERTIONS="true",
        CARGO_PROFILE_TEST_OVERFLOW_CHECKS="true",
        CARGO_TERM_COLOR="never",
        CARGO_TARGET_DIR=str(OUTPUT / "build"),
        NEXTEST_STATE_DIR=str(OUTPUT / "nextest-state"),
    )
    # The experiment starts from an empty target directory, never cached evidence.
    METADATA = {
        "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "rustc": subprocess.check_output(["rustc", "-Vv"], text=True),
        "cargo": subprocess.check_output(["cargo", "-V"], text=True),
        "nextest": subprocess.check_output(["cargo", "nextest", "--version"], text=True),
        "platform": platform.platform(),
        "cpu": platform.processor(),
        "logical_cpus": os.cpu_count(),
        "features": args.features,
        "opt_level": args.opt_level,
        "threads": args.threads,
        "repeats": args.repeats,
        "target_cache": "cold at first build; warm thereafter",
        "debug_assertions": True,
        "overflow_checks": True,
    }
    RECORDS = []
    print(json.dumps(METADATA), flush=True)
    flags = ["--locked", "--offline"]
    if args.features:
        flags.extend(["--features", args.features])
    targets = ["--lib", "--bins", "--tests"]
    build_command = [
        "cargo", "test", *flags, *targets, "--no-run", "--message-format=json", "--timings",
    ]
    build = run(build_command, "compile-cold", 2400, merge=False)
    cargo, paths = cargo_inventory(build)
    run(build_command, "compile-warm", 900, merge=False)
    nextest, ids = nextest_inventory(
        run(["cargo", "nextest", "list", *flags, *targets, "--message-format", "json"],
            "nextest-list", 900, merge=False)
    )
    (OUTPUT / "inventory.json").write_text(
        json.dumps({"::".join(key): tests for key, tests in sorted(cargo.items())}, indent=2),
        encoding="utf-8",
    )
    require_equal(cargo, nextest, "binary-qualified inventory including ignored cases")
    expected = expected_outcomes(cargo)
    # nextest resolves its store under the workspace independently of Cargo target-dir.
    # Give every comparison its own store so concurrent comparisons cannot mix reports.
    store = OUTPUT / "nextest-store"
    config = OUTPUT / "nextest.toml"
    config.write_text(
        f"[store]\ndir = {json.dumps(store.as_posix(), ensure_ascii=False)}\n\n"
        + Path(".config/nextest.toml").read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    report = store / "issue10" / "junit.xml"
    for repeat in range(args.repeats):
        # Alternate ordering to avoid always favoring the second runner.
        order = ["cargo", "nextest"] if repeat % 2 == 0 else ["nextest", "cargo"]
        for runner in order:
            if runner == "cargo":
                log = run(
                    ["cargo", "test", *flags, *targets, "--no-fail-fast",
                     "--", "--test-threads", str(args.threads)],
                    f"cargo-test-{repeat}", 2700,
                )
                require_equal(expected, cargo_outcomes(log, paths), "Cargo outcomes")
            else:
                report.unlink(missing_ok=True)
                saved = OUTPUT / f"nextest-test-{repeat}.xml"
                try:
                    run(
                        ["cargo", "nextest", "run", *flags, *targets, "--profile", "issue10",
                         "--config-file", str(config), "--test-threads", str(args.threads)],
                        f"nextest-test-{repeat}", 2700,
                    )
                finally:
                    if report.is_file():
                        shutil.copyfile(report, saved)
                if not saved.is_file():
                    raise RuntimeError(f"nextest did not emit the expected JUnit report: {report}")
                require_equal(expected, junit_outcomes(saved, ids), "nextest outcomes")
    run(["cargo", "test", *flags, "--doc"], "doctests", 600)
    print(f"Parity passed: {len(expected)} cases; ignored={sum(v == 'ignored' for v in expected.values())}")
    (OUTPUT / "parity-passed.txt").write_text(
        f"cases={len(expected)} repeats={args.repeats}\n", encoding="utf-8",
    )


if __name__ == "__main__":
    main()
