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
    for file in ("README.md", "config.example.json", "LICENSE", "examples/count-lines.js",
                 "examples/count-lines.test.json", "examples/notes.txt"):
        package.write(file)
    for name in ("mule-yaml-audit", "mule-pom-audit", "mule-xml-summary", "mule-project-review", "mule-report-markdown"):
        for ext in (".js", ".test.json", ".meta.json"):
            package.write("examples/" + name + ext)
    for file in ("LICENSE", "NOTICE", "jillclimb/runtime/builtins/lunar/vendor/icu4x/LICENSE",
                 "jillclimb/runtime/builtins/time_zone/LICENSE"):
        package.write(upstream / file, f"jillclimb/{file}")
print(archive)
