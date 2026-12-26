// SPDX-License-Identifier: Apache-2.0
#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    delay(12.5e-9);
    delay(30.0e-9);
    delay(40.0e-9);
    delay(50.0e-9);
    status(B);
    rgpulse(pw, oph, rof1, rof2);
    status(C);
}
