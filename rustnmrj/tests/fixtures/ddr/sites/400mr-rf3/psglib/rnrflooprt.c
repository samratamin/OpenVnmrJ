/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int observe_phases[] = {0, 2, 1, 3};
static int rf3_phases[] = {1, 3, 0, 2};

void pulsesequence(void)
{
    settable(t1, 4, observe_phases);
    settable(t2, 4, rf3_phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    dec2power(40);
    dec2pwrf(1300);
    dec2unblank();
    if (getval("rnmod") == 2) modn(ct, two, v1);
    else modn(ct, three, v1);
    incr(v1);
    starthardloop(v1);
    rgpulse(3.0e-6, t1, 0.0, 0.0);
    delay(12.0e-6);
    dec2rgpulse(4.0e-6, t2, 1.0e-6, 1.0e-6);
    delay(16.0e-6);
    endhardloop();
    dec2blank();
    status(C);
}
