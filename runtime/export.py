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


def adapt_integer_issuer(source):
    # LLVM's Windows COFF writer traps on the upstream 64 KiB static.
    # Keep all 52 significant pointer bits and use the remaining 36 bits
    # of the 11-byte serial for a checked, non-wrapping counter.
    replacements = [
        ("sixteen\n// known zero bits, leaving forty", "twelve\n// known zero bits, leaving 36"),
        ("#[repr(align(65536))]", "#[repr(align(4096))]"),
        ("(1 << 40) - 1", "(1 << 36) - 1"),
        ("let [_, _, a2, a3, a4, a5, a6, a7] = address;",
         "let [_, a1, a2, a3, a4, a5, a6, a7] = address;"),
        ("serial: [a2, a3, a4, a5, a6, a7, n0, n1, n2, n3, n4]",
         "serial: [a1 | n4, a2, a3, a4, a5, a6, a7, n0, n1, n2, n3]"),
    ]
    for old, new in replacements:
        if source.count(old) != 1:
            raise ValueError(f"Review Windows IntegerIssuer patch for upstream change: {old}")
        source = source.replace(old, new)
    return "// Modified by intrunner for Windows COFF alignment and ID packing.\n" + source


issuer = crates / "jillclimb_integer_id/lib.rs"
issuer.write_text(adapt_integer_issuer(issuer.read_text()))
