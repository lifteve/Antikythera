"""Run the bounded managed-room checks with the pinned Alloy CLI."""
import hashlib
from pathlib import Path
import subprocess
import tempfile
import urllib.request

VERSION = "6.2.0"
SHA256 = "6037cbeee0e8423c1c468447ed10f5fcf2f2743a2ffc39cb1c81f2905c0fdb9d"
URL = ("https://repo.maven.apache.org/maven2/org/alloytools/org.alloytools.alloy.dist/"
       f"{VERSION}/org.alloytools.alloy.dist-{VERSION}.jar")
MODEL = Path(__file__).resolve().parents[1] / "formal" / "RoomAccess.als"


def alloy_jar():
    jar = Path.home() / ".local" / "share" / "alloy" / VERSION / "alloy.jar"
    if jar.exists():
        if hashlib.sha256(jar.read_bytes()).hexdigest() != SHA256:
            raise SystemExit(f"Unexpected SHA-256 for {jar}. Check the file before retrying.")
        return jar
    jar.parent.mkdir(parents=True, exist_ok=True)
    with urllib.request.urlopen(URL, timeout=60) as response:
        data = response.read(32 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise SystemExit("Alloy download failed SHA-256 verification")
    with tempfile.TemporaryDirectory(dir=jar.parent) as staging:
        temp = Path(staging) / "alloy.jar"
        temp.write_bytes(data)
        temp.replace(jar)
    return jar


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as output:
        # Every check and witness has an explicit expectation. Alloy fails on mismatch.
        result = subprocess.run([
            "java", "-Xmx512m", "-jar", str(alloy_jar()), "exec",
            "-c", "*", "-t", "none", "-o", str(Path(output) / "run"), str(MODEL),
        ], timeout=120)
        raise SystemExit(result.returncode)
