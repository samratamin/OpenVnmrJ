#include <standard.h>

void pulsesequence(void)
{
    initval(2.0 * ((int)(d2 * getval("sw1") + 0.5) % 2), v14);
    assign(v14, v1);
    add(v1, one, v2);
    if (getval("phase") == 2.0) incr(v2);
    status(A);
    obspower(40);
    decpower(21);
    delay(d1);
    status(B);
    obspwrf(3010);
    decpwrf(2445);
    decrgpulse(8.3e-6, v1, rof1, rof2);
    delay(d2);
    simpulse(pw, 5.5e-6, v2, two, rof1, rof2);
    obspower(tpwr);
    decpower(dpwr);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
