"""Prepare the official Bazel Cargo export for native Windows compilation."""
from pathlib import Path
import shutil
import sys

root = Path(sys.argv[1])
out = Path("target/native")
shutil.copytree(root / "bazel-bin/cargo_workspace", out, dirs_exist_ok=True,
                copy_function=shutil.copyfile)
crates = out / "crates"
out.chmod(0o755)
crates.chmod(0o755)


def package(name, deps, target):
    path = crates / name
    path.mkdir(exist_ok=True)
    manifest = f"""[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

{target}

[dependencies]
"""
    for dep in deps:
        manifest += f'{dep} = {{ path = "../{dep}" }}\n'
    (path / "Cargo.toml").write_text(manifest)
    return path


libraries = []
for lib in ["immediate_executor", "local_storage", "script_grant", "tick_clock"]:
    name = "jillclimb_" + lib
    libraries.append(name)
    path = package(name, ["jillclimb"], '[lib]\npath = "lib.rs"')
    shutil.copyfile(root / "host/lib" / lib / "lib.rs", path / "lib.rs")

host = package("jillclimb_host", ["jillclimb", *libraries], '[lib]\npath = "lib.rs"')
shutil.copyfile(root / "tests/conformance/host/lib.rs", host / "lib.rs")
worker = package("intrunner_worker", ["jillclimb", "jillclimb_local_storage"],
                 '[[bin]]\nname = "intrunner_worker"\npath = "worker.rs"\n'
                 'test = false\n[dev-dependencies]\njillclimb_host = {path="../jillclimb_host"}')
for file in ["bridge.js", "worker.rs"]:
    shutil.copyfile(Path("runtime") / file, worker / file)
tests = worker / "tests"
tests.mkdir(exist_ok=True)
shutil.copyfile(root / "tests/suites/host/example.rs", tests / "example.rs")
shutil.copytree(root / "tests/suites/host/example_cases", tests / "example_cases", dirs_exist_ok=True)
