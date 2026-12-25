// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPSEQ first = getpostc7("c7X", 5, 45.25, 0.01, 1, 1);
    MPSEQ second = getspc5("spc5H", 8, first.phAccum, 0.0, 2, 1);
    MPSEQ third = getpostc6("c6X", 4, second.phAccum, 0.0, 3, 1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _mpseqon(first, one);
    delay(first.t);
    _mpseqoff(first);
    _mpseqon(second, two);
    delay(second.t);
    _mpseqoff(second);
    _mpseqon(third, three);
    delay(third.t);
    _mpseqoff(third);
    rgpulse(pw, zero, 0.0, 0.0);
    rcvron();
    status(C);
}
