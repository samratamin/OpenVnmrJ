// SPDX-License-Identifier: Apache-2.0

#include <standard.h>
#include <solidstandard.h>
#include <pboxpulse.h>

void pulsesequence(void)
{
    PBOXPULSE first = getpboxpulse("sft1A", 0, 1);
    PBOXPULSE second = getpboxpulse("sft2A", 0, 1);
    PBOXPULSE third = getpboxpulse("sft3A", 0, 1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    rgpulse(pw, zero, 0.0, 0.0);
    _pboxpulse(second, one);
    delay(20e-6);
    _pboxsimpulse(first, second, one, two);
    delay(20e-6);
    _pboxsim3pulse(first, second, third, three, two, one);
    rcvron();
    status(C);
}
