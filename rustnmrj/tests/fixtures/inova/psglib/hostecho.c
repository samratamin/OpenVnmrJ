#include <standard.h>

/* Host-side simulator example with a shortened first pulse. */
void pulsesequence(void)
{
    double preparation = getval("p1") / 2.0;
    status(A);
    delay(d1 / 2.0);
    status(B);
    rgpulse(preparation, one, rof1, rof2);
    hsdelay(d2 + 0.000002);
    status(C);
    pulse(pw, oph);
}
