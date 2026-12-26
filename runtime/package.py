"""Bundle the two native executables and a runnable workspace."""
from pathlib import Path
import platform
import sys
from zipfile import ZipFile, ZIP_DEFLATED

target = Path("target")
upstream = Path(sys.argv[1]) if len(sys.argv) > 1 else target / "jillclimb"
suffix = ".exe" if sys.platform == "win32" else ""
archive = target / f"intrunner-{platform.system()}-{platform.machine()}.zip"
with ZipFile(archive, "w", compression=ZIP_DEFLATED) as package:
    for binary in ("intrunner", "intrunner_worker"):
        package.write(target / "release" / (binary + suffix), binary + suffix)
    for file in ("README.md", "config.example.json", "LICENSE", "examples/count-lines.js", "examples/count-lines.test.json", "examples/notes.txt",
                 "examples/mule-yaml-audit.js", "examples/mule-yaml-audit.test.json",
                 "examples/mule-pom-audit.js", "examples/mule-pom-audit.test.json"):
        package.write(file)
    for file in ("LICENSE", "NOTICE", "jillclimb/runtime/builtins/lunar/vendor/icu4x/LICENSE",
                 "jillclimb/runtime/builtins/time_zone/LICENSE"):
        package.write(upstream / file, f"jillclimb/{file}")
print(archive)
