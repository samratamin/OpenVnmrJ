// SPDX-License-Identifier: Apache-2.0
#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    xgate(getval("xperiods"));
    status(B);
    rgpulse(pw, zero, rof1, rof2);
    xgate(1.0);
    rgpulse(pw, oph, rof1, rof2);
    status(C);
}
