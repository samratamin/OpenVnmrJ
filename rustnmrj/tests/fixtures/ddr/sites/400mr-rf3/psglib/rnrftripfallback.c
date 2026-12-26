/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>

static int observe_phase[] = {0, 2, 1, 3};
static int first_dec_phase[] = {1, 1, 3, 3};
static int second_dec_phase[] = {2, 0, 3, 1};

void pulsesequence(void)
{
    double observe = getval("rnwidth1") * 1.0e-6;
    double first_dec = getval("rnwidth2") * 1.0e-6;
    double second_dec = getval("rnwidth3") * 1.0e-6;

    settable(t1, 4, observe_phase);
    settable(t2, 4, first_dec_phase);
    settable(t3, 4, second_dec_phase);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    decpower(33);
    decpwrf(1200);
    dec2power(44);
    dec2pwrf(1300);
    int shape = (int)getval("rnmode");
    sim3shaped_pulse("gauss", shape == 1 ? "not_present" : "gauss",
                    shape == 2 ? "" : "gauss", observe, first_dec, second_dec,
                    t1, t2, t3, 1.0e-6, 2.0e-6);
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    status(C);
}
