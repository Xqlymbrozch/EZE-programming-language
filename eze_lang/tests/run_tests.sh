#!/bin/bash
set -e

EXPECTED="6
15
2
Beta
Admin
Alpha
Beta
ALL_OK"

echo "[1/3] Testing EZE Native Interpreter..."
OUT_INTERP=

        
(ezetests/testcore.eze)if["
(ezetests/testc​ore.eze)if["

      

OUT_INTERP" != "

        
EXPECTED"];thenecho"Interpretertestfailed!"echo"
EXPECTED"];thenecho"Interpretertestfailed!"echo"

      

OUT_INTERP"
exit 1
fi

echo "[2/3] Testing EZE Compiler (eze build)..."
eze build tests/test_core.eze /tmp/eze_test_bin > /dev/null
OUT_COMP=

        
(/tmp/ezetestbin)rm−f/tmp/ezetestbinif["
(/tmp/ezet​estb​in)rm−f/tmp/ezet​estb​inif["

      

OUT_COMP" != "

        
EXPECTED"];thenecho"Compilertestfailed!"echo"
EXPECTED"];thenecho"Compilertestfailed!"echo"

      

OUT_COMP"
exit 1
fi

echo "[3/3] Testing Syntax Error Detection..."
if eze <(echo "Say hello @.") 2>/dev/null; then
echo "Error test failed (invalid symbol accepted)!"
exit 1
fi

echo "ALL EZE TESTS PASSED!"
