// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    double outer = getval("echoCount");
    double inner = getval("innerCount");
    double points = np / (1 + outer * inner);

    initval(outer, v1);
    initval(inner, v3);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, oph, rof1, rof2);
    startacq(5e-6);
    acquire(points, 1.0 / sw);
    loop(v1, v2);
        loop(v3, v4);
            rcvroff();
            delay(12.5e-6);
            obspwrf(1840);
            rgpulse(10.25e-6, two, 2.0e-6, 3.0e-6);
            rcvron();
            delay(7e-6);
            acquire(points, 1.0 / sw);
        endloop(v4);
    endloop(v2);
    endacq();
}
