#include <standard.h>

void pulsesequence(void)
{
    static int receiver[4] = {0, 2, 1, 3};
    settable(t1, 4, receiver);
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
    incr(v2);
    rgradient('z', -412.5);
    delay(90e-6);
    simpulse(pw, 5.5e-6, v2, two, rof1, rof2);
    delay(110e-6);
    rgradient('z', 0.0);
    setreceiver(t1);
    obspower(tpwr);
    decpower(dpwr);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
