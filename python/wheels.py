"""python python/wheels.py FOLDER OUT: packages for PyPI, one for each system.

FOLDER has the archives of a release (quartile-TARGET.tar.gz or .zip). Each package
is the Python code with the program from one archive, so `pip install quartile`
is all that is needed. Needs `pip install build wheel`.
"""
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

# The oldest systems that the programs of release.yml run on.
SYSTEMS = {
    "x86_64-unknown-linux-gnu": "manylinux_2_34_x86_64",
    "aarch64-unknown-linux-gnu": "manylinux_2_34_aarch64",
    "x86_64-apple-darwin": "macosx_10_12_x86_64",
    "aarch64-apple-darwin": "macosx_11_0_arm64",
    "x86_64-pc-windows-msvc": "win_amd64",
}


def python(*arguments):
    subprocess.run([sys.executable, "-m", *map(str, arguments)], check=True, stdout=subprocess.DEVNULL)


archives, out = Path(sys.argv[1]), Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory() as temporary:
    temporary = Path(temporary)
    source = shutil.copytree(Path(__file__).parent, temporary / "source", ignore=shutil.ignore_patterns("build", "*.egg-info"))
    python("build", "--wheel", "--outdir", temporary, source)
    [plain] = temporary.glob("*.whl")
    for target, system in SYSTEMS.items():
        [archive] = archives.glob(f"quartile-{target}.*[pz]")
        program = temporary / target
        shutil.unpack_archive(archive, program)
        python("wheel", "unpack", "--dest", program / "wheel", plain)
        [folder] = (program / "wheel").iterdir()
        scripts = folder / f"{folder.name}.data" / "scripts"
        scripts.mkdir(parents=True)
        name = "quartile.exe" if "windows" in target else "quartile"
        shutil.copy(program / name, scripts)
        (scripts / name).chmod(0o755)
        info = folder / f"{folder.name}.dist-info"
        for license in program.glob("LICENSE-*"):
            (info / "licenses").mkdir(exist_ok=True)
            shutil.copy(license, info / "licenses")
        about = (info / "WHEEL").read_text()
        about = re.sub("(?m)^Tag: .*$", f"Tag: py3-none-{system}", about).replace("Purelib: true", "Purelib: false")
        (info / "WHEEL").write_text(about)
        python("wheel", "pack", "--dest-dir", out, folder)
for wheel in sorted(out.glob("*.whl")):
    print(wheel.name, f"{wheel.stat().st_size / 1e6:.1f} MB")
