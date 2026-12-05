import os
import subprocess
import sys

EXPECTED = "\n".join([
    "6",
    "15",
    "2",
    "Beta",
    "Admin",
    "Alpha",
    "Beta",
    "ALL_OK",
]) + "\n"

def run(cmd):
    return subprocess.run(cmd, capture_output=True, text=True)

print("[1/3] Testing EZE Native Interpreter...")
res = run(["eze", "tests/test_core.eze"])
if res.returncode != 0 or res.stdout != EXPECTED:
    print("Interpreter test failed!")
    print("STDOUT:", res.stdout)
    print("STDERR:", res.stderr)
    sys.exit(1)

print("[2/3] Testing EZE Compiler (eze build)...")
tmp_bin = "/tmp/eze_test_bin"
res_b = run(["eze", "build", "tests/test_core.eze", tmp_bin])
if res_b.returncode != 0:
    print("Compiler build failed!", res_b.stderr)
    sys.exit(1)

res_c = run([tmp_bin])
if os.path.exists(tmp_bin):
    os.remove(tmp_bin)
if res_c.returncode != 0 or res_c.stdout != EXPECTED:
    print("Compiled binary test failed!")
    print("STDOUT:", res_c.stdout)
    sys.exit(1)

print("[3/3] Testing Syntax Error Detection...")
bad_eze = "/tmp/eze_bad_test.eze"
with open(bad_eze, "w") as f:
    f.write("Say hello @.\n")
res_err = run(["eze", bad_eze])
os.remove(bad_eze)
if res_err.returncode == 0:
    print("Error test failed (invalid symbol was accepted)!")
    sys.exit(1)

print("ALL EZE TESTS PASSED!")
