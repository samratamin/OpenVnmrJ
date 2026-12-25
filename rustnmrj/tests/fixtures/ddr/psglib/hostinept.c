// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    GP transfer = getinept("ineptXH");
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    if (getval("refTest") > 0.0) {
        MPDEC first = getmpdec("hdec1H", 0, 0.0, 0.0, 1, 1);
        MPDEC second = getmpdec("hdec2H", 0, 0.0, 0.0, 1, 1);
        strcpy(first.mps.ch, "obs");
        strcpy(second.mps.ch, "obs");
        double short1 = getval("pwHshort1");
        double short2 = getval("pwHshort2");
        transfer.t1 -= 2.0 * short1;
        transfer.t2 -= 2.0 * short1;
        transfer.t3 -= 2.0 * short2;
        transfer.t4 -= 2.0 * short2;
        first.t = 2.0 * first.mps.t;
        second.t = 3.0 * second.mps.t;
        _ineptrefdec2(transfer, zero, one, two, three, one, two,
                      first, zero, second, two, short1, short2);
    } else {
        _inept(transfer, zero, one, two, three);
    }
    rcvron();
    status(C);
}
