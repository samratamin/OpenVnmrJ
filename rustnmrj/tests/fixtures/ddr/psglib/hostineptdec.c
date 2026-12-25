// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    GP transfer = getinept("ineptXH");
    MPDEC first = getmpdec("hdec1H", 0, 0.0, 0.0, 1, 1);
    strcpy(first.mps.ch, "obs");
    first.t = 2.0 * first.mps.t;
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    if (getval("refTest") > 0.0) {
        MPDEC second = getmpdec("hdec2H", 0, 0.0, 0.0, 1, 1);
        strcpy(second.mps.ch, "obs");
        second.t = 3.0 * second.mps.t;
        _ineptrefdec(transfer, zero, one, two, three, one, two, first, one, second, two);
    } else {
        _ineptdec(transfer, zero, one, two, three, first, one);
    }
    rcvron();
    status(C);
}
