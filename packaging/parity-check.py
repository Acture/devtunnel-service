#!/usr/bin/env python3
"""Compare the installed 0.1.0 wheel with a built Rust CLI, without a daemon.

No source imports, cloud calls, real systemctl, or user configuration. See
tests/parity.md for the small, explicit set of intentional differences.
"""

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path

PYTHON_ENV = b"Environment=PYTHONDONTWRITEBYTECODE=1\n"


def run(command, args, env, cwd):
    return subprocess.run(
        [*command, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=20,
        check=False,
    )


def units_without_python_env(data, expected):
    assert data.count(PYTHON_ENV) == expected, data
    return data.replace(PYTHON_ENV, b"")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    python = [str(args.python.absolute()), "-I", "-m", "devtunnel_service"]
    rust = [str(args.rust.resolve())]
    records = []
    with tempfile.TemporaryDirectory(prefix="devtunnel-parity-") as folder:
        root = Path(folder)
        home, config, commands = root / "home", root / "config space%雪", root / "bin"
        for path in (home, commands):
            path.mkdir()
        (root / "runtime").mkdir(mode=0o700)
        calls = root / "systemctl.log"
        systemctl = commands / "systemctl"
        systemctl.write_text(
            '#!/bin/sh\nset -eu\nprintf "%s\\n" "$*" >> "$PARITY_CALLS"\n'
            'if [ "$1" = --system ]; then\n'
            '  printf "%s\\n" "$PARITY_LOAD_STATE"\n'
            '  exit "$PARITY_SHOW_EXIT"\nfi\n'
        )
        systemctl.chmod(0o755)
        # Actual entry paths are persistent; unit starts are intercepted above.
        env = {
            "PATH": f"{commands}:/usr/bin:/bin",
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(config),
            "XDG_CACHE_HOME": str(root / "cache"),
            "XDG_DATA_HOME": str(root / "data"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_RUNTIME_DIR": str(root / "runtime"),
            "UV_CACHE_DIR": str(root / "uv"),
            "LC_ALL": "C.UTF-8",
            "PYTHONDONTWRITEBYTECODE": "1",
            "PARITY_CALLS": str(calls),
            "PARITY_LOAD_STATE": "not-found",
            "PARITY_SHOW_EXIT": "0",
        }
        probe = run(
            python[:2],
            [
                "-c",
                "import devtunnel_service as p; print(p.__version__); print(p.__file__)",
            ],
            env,
            root,
        )
        assert probe.returncode == 0, probe.stderr
        version, installed = probe.stdout.decode().splitlines()
        assert version == "0.1.0" and "site-packages" in installed, probe.stdout

        def record(name, py, rs, difference=None):
            records.append(
                {
                    "case": name,
                    "python": {
                        "exit": py.returncode,
                        "stdout": py.stdout.decode(),
                        "stderr": py.stderr.decode(),
                    },
                    "rust": {
                        "exit": rs.returncode,
                        "stdout": rs.stdout.decode(),
                        "stderr": rs.stderr.decode(),
                    },
                    "documented_difference": difference,
                }
            )

        def pair(name, argv, code=0, error=None, unit_count=None):
            py = run(python, argv, env, root)
            rs = run(rust, argv, env, root)
            record(name, py, rs)
            assert py.returncode == rs.returncode == code, records[-1]
            if error:
                for output in (py, rs):
                    assert output.stdout == b"", records[-1]
                    assert output.stderr.startswith(error.encode() + b": "), records[-1]
                    assert len(output.stderr.splitlines()) == 1, records[-1]
            elif unit_count is not None:
                assert units_without_python_env(py.stdout, unit_count) == rs.stdout, (
                    records[-1]
                )
                assert PYTHON_ENV not in rs.stdout, records[-1]
                assert py.stderr == rs.stderr, records[-1]
                records[-1]["documented_difference"] = (
                    "Python-only unit environment (D1)"
                )
            else:
                assert (py.stdout, py.stderr) == (rs.stdout, rs.stderr), records[-1]
            return py, rs

        deploy = [
            "deploy",
            "--name",
            "example",
            "--tunnel-id",
            "sample.usw2",
            "--port",
            "4000",
            "--binary",
            "/bin/sh",
            "--entry-point",
            "/bin/sh",
        ]
        for name, extra in [
            ("dry-run", []),
            ("sorted-ports", ["--port", "22", "--port", "65535"]),
            ("repeated-option", ["--name", "other"]),
            ("python-int-port", ["--port", "+5_000"]),
            ("quoted-entry", ["--entry-point", '/opt/a b/50%/"雪"/tool']),
            ("relative-entry", ["--entry-point", "relative/tool"]),
        ]:
            pair(name, [*deploy, *extra, "--dry-run"], unit_count=2)
            assert not config.exists() and not calls.exists(), name

        for name, extra in [
            ("bad-name", ["--name", "../escape"]),
            ("bad-id", ["--tunnel-id", "bad id"]),
            ("zero-port", ["--port", "0"]),
            ("overflow-port", ["--port", "99999999999999999999999999999"]),
            ("duplicate-port", ["--port", "4000"]),
            ("control-path", ["--entry-point", "/opt/line\nbreak"]),
        ]:
            pair(name, [*deploy, *extra, "--dry-run"], code=1, error="ValueError")
            assert not config.exists() and not calls.exists(), name

        # Real parse/console boundaries, with the parser's distinct wording recorded.
        for argv in (
            [],
            ["unknown"],
            ["deploy"],
            ["doctor"],
            ["--unknown"],
            [*deploy, "--port", "oops"],
        ):
            py = run(python, argv, env, root)
            rs = run(rust, argv, env, root)
            record(f"usage:{argv}", py, rs, "argparse/clap usage rendering (D2)")
            assert py.returncode == rs.returncode == 2, records[-1]
            assert not py.stdout and not rs.stdout, records[-1]
            assert b"error:" in py.stderr, records[-1]
            assert b"error:" in rs.stderr if argv else b"Usage:" in rs.stderr, records[
                -1
            ]

        # Successful help/version never invokes a subprocess or writes config.
        for argv in (
            ["--help"],
            ["deploy", "--help"],
            ["host", "--help"],
            ["--version"],
        ):
            py, rs = run(python, argv, env, root), run(rust, argv, env, root)
            record(str(argv), py, rs, "CLI help / 0.1.0 vs 0.2.0 (D2/D3)")
            assert (
                py.returncode == rs.returncode == 0 and not py.stderr and not rs.stderr
            )
            assert (
                b"devtunnel-service" in py.stdout and b"devtunnel-service" in rs.stdout
            )
            if argv == ["--version"]:
                assert py.stdout == b"devtunnel-service 0.1.0\n"
                assert rs.stdout == b"devtunnel-service 0.2.0\n"
            assert not config.exists() and not calls.exists()

        sample = {
            "tunnel_id": "sample.usw2",
            "binary": "/bin/false",
            "ports": [4000],
            "allow_anonymous": False,
        }
        config_file = root / "input.json"
        cases = [
            ("not-object", []),
            ("bad-id", {**sample, "tunnel_id": "--bad"}),
            ("bad-binary", {**sample, "binary": "relative"}),
        ]
        for ports in ([], [0], [65536], [True], ["4000"], [4000, 4000], None):
            cases.append((f"ports:{ports}", {**sample, "ports": ports}))
        for value in (None, "false", 0):
            cases.append((f"anonymous:{value}", {**sample, "allow_anonymous": value}))
        for name, value in cases:
            config_file.write_text(json.dumps(value))
            for action in ("doctor", "renew", "host"):
                pair(
                    f"config:{name}:{action}",
                    [action, "--config", str(config_file)],
                    code=1,
                    error="ValueError",
                )
        for data, prefix in (
            (b"{", "JSONDecodeError"),
            (b"\xff", "UnicodeDecodeError"),
        ):
            config_file.write_bytes(data)
            pair(prefix, ["doctor", "--config", str(config_file)], code=1, error=prefix)
        pair(
            "missing-config",
            ["doctor", "--config", str(root / "missing")],
            code=1,
            error="FileNotFoundError",
        )
        pair(
            "directory-config",
            ["doctor", "--config", str(home)],
            code=1,
            error="IsADirectoryError",
        )
        for legacy in (False, True):
            config_file.write_text(
                json.dumps(
                    {
                        **sample,
                        **({"identity": {"selector": "ignored"}} if legacy else {}),
                    }
                )
            )
            # show vs token is an intentional SDK migration; both fail safely.
            pair(
                f"credential-failure:legacy={legacy}",
                ["doctor", "--config", str(config_file)],
                code=1,
                error="RuntimeError",
            )
            records[-1]["documented_difference"] = "show vs token (D5)"

        for binary, prefix in (
            (root / "missing-cli", "FileNotFoundError"),
            (root / "not-executable", "PermissionError"),
        ):
            if prefix == "PermissionError":
                binary.write_text("not executable")
                binary.chmod(0o600)
            config_file.write_text(json.dumps({**sample, "binary": str(binary)}))
            pair(
                prefix + ":cli",
                ["doctor", "--config", str(config_file)],
                code=1,
                error=prefix,
            )
        failure_cli = root / "failure-cli"
        for body, code in (
            ("echo fictional-secret; echo fictional-secret >&2; exit 3", 3),
            ("kill -9 $$", -9),
        ):
            failure_cli.write_text(f"#!/bin/sh\n{body}\n")
            failure_cli.chmod(0o755)
            config_file.write_text(json.dumps({**sample, "binary": str(failure_cli)}))
            py, rs = pair(
                f"cli-exit:{code}",
                ["doctor", "--config", str(config_file)],
                code=1,
                error="RuntimeError",
            )
            for output in (py, rs):
                assert f"failed with exit {code};".encode() in output.stderr
                assert b"fictional-secret" not in output.stderr
            records[-1]["documented_difference"] = "show vs token (D5)"

        for value in (True, "absent"):
            document = dict(sample)
            if value == "absent":
                del document["allow_anonymous"]
            else:
                document["allow_anonymous"] = value
            config_file.write_text(json.dumps(document))
            argv = ["doctor", "--config", str(config_file)]
            py, rs = run(python, argv, env, root), run(rust, argv, env, root)
            record(
                f"anonymous-extension:{value}",
                py,
                rs,
                "optional boolean / explicit opt-in (D4)",
            )
            assert py.returncode == rs.returncode == 1
            assert py.stderr.startswith(
                b"ValueError: This service requires allow_anonymous=false\n"
            )
            assert rs.stderr.startswith(
                b"RuntimeError: devtunnel token failed with exit 1;"
            )
        py, rs = (
            run(python, [*deploy, "--allow-anonymous", "--dry-run"], env, root),
            run(rust, [*deploy, "--allow-anonymous", "--dry-run"], env, root),
        )
        record("anonymous-deploy-extension", py, rs, "explicit opt-in (D4)")
        assert py.returncode == 2 and rs.returncode == 0
        assert b"unrecognized arguments: --allow-anonymous" in py.stderr
        assert rs.stderr.startswith(b"Warning: allow_anonymous is enabled:")

        # Full installation through both real CLI entry points. Only systemctl is
        # replaced; systemd-analyze validates the generated units without a daemon.
        assert shutil.which("systemd-analyze", path=env["PATH"]), (
            "systemd-analyze is required"
        )

        def install(command, extra, reinstall):
            if config.exists():
                shutil.rmtree(config)  # always the private TemporaryDirectory child
            calls.unlink(missing_ok=True)
            result = run(command, [*deploy, *extra], env, root)
            assert result.returncode == 0, (command, result.stdout, result.stderr)
            if reinstall:
                result = run(
                    command,
                    [*deploy, *extra, "--port", "5000", "--entry-point", "/bin/bash"],
                    env,
                    root,
                )
                assert result.returncode == 0, (command, result.stdout, result.stderr)
            snapshot = {
                str(p.relative_to(config)): (p.read_bytes(), p.stat().st_mode & 0o777)
                for p in config.rglob("*")
                if p.is_file()
            }
            assert (config / "devtunnel-service").stat().st_mode & 0o777 == 0o700
            return result, snapshot, calls.read_bytes()

        for extra, reinstall in (
            ([], False),
            (["--start"], False),
            (["--port", "22"], False),
            ([], True),
        ):
            py, py_files, py_calls = install(python, extra, reinstall)
            rs, rs_files, rs_calls = install(rust, extra, reinstall)
            record(
                f"install:{extra}:reinstall={reinstall}",
                py,
                rs,
                "Python-only unit environment (D1)",
            )
            assert py.returncode == rs.returncode == 0, records[-1]
            expected_stdout = py.stdout
            if extra == ["--start"]:
                old = b"Hosting requested. Inspect systemctl status/journal; CLI readiness is not yet certified.\n"
                new = b"Hosting requested. Inspect systemctl status/journal; host readiness is not yet certified.\n"
                assert expected_stdout.startswith(old) and rs.stdout.startswith(new)
                expected_stdout = new + expected_stdout[len(old) :]
                records[-1]["documented_difference"] += (
                    "; SDK host readiness wording (D5)"
                )
            assert expected_stdout == rs.stdout and py.stderr == rs.stderr, records[-1]
            assert py_calls == rs_calls, (py_calls, rs_calls)
            expected_calls = [
                f"--system show devtunnel-example{suffix} -p LoadState --value"
                for suffix in (".service", "-renew.service", "-renew.timer")
            ] + ["--user daemon-reload"]
            if extra == ["--start"]:
                expected_calls += [
                    "--user enable devtunnel-example.service devtunnel-example-renew.timer",
                    "--user restart devtunnel-example.service devtunnel-example-renew.timer",
                ]
            if reinstall:
                expected_calls *= 2
            assert rs_calls.decode().splitlines() == expected_calls, rs_calls
            assert py_files.keys() == rs_files.keys() and len(py_files) == (
                7 if reinstall else 4
            )
            for path, (data, mode) in py_files.items():
                if path.endswith((".service", ".service.previous")):
                    data = units_without_python_env(data, 1)
                assert rs_files[path] == (data, mode) and mode == 0o600, path
            written = json.loads(rs_files["devtunnel-service/example.json"][0])
            expected_ports = [22, 4000] if extra == ["--port", "22"] else [4000]
            if reinstall:
                expected_ports += [5000]
            assert written == {
                "tunnel_id": "sample.usw2",
                "binary": str(Path("/bin/sh").resolve()),
                "ports": expected_ports,
                "allow_anonymous": False,
            }, written
            records[-1]["files_sha256"] = {
                p: hashlib.sha256(data).hexdigest() for p, (data, _) in rs_files.items()
            }
            records[-1]["systemctl"] = rs_calls.decode()
        shutil.rmtree(config)
        for state, status in (("loaded", "0"), ("", "0"), ("", "1")):
            env.update(PARITY_LOAD_STATE=state, PARITY_SHOW_EXIT=status)
            pair(f"ownership:{state}:{status}", deploy, code=1, error="ValueError")
            assert not config.exists()
        env.update(PARITY_LOAD_STATE="not-found", PARITY_SHOW_EXIT="0")
        unmanaged = config / "systemd/user/devtunnel-example.service"
        unmanaged.parent.mkdir(parents=True)
        unmanaged.write_bytes(b"unmanaged sentinel\n")
        pair("unmanaged-unit", deploy, code=1, error="ValueError")
        assert unmanaged.read_bytes() == b"unmanaged sentinel\n"
        assert not (config / "devtunnel-service").exists()

    report = {
        "reference": installed,
        "reference_version": version,
        "cases": records,
        "result": "passed",
    }
    if args.report:
        args.report.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
    print(
        f"{len(records)} parity cases passed; documented differences: tests/parity.md"
    )


if __name__ == "__main__":
    main()
