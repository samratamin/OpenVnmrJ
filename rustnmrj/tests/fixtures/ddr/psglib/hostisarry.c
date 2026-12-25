// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    delay(isarry("d1") ? 13e-6 : 17e-6);
    delay(isarry("pw") ? 19e-6 : 23e-6);
    delay(isarry("aArray") ? 29e-6 : 31e-6);
    delay(isarry("aAr") ? 37e-6 : 41e-6);
    delay(isarry("Array") ? 43e-6 : 47e-6);
    status(B);
    rgpulse(pw, oph, rof1, rof2);
    status(C);
}
