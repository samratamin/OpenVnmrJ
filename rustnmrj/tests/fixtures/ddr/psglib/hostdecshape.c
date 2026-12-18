#include <standard.h>

void pulsesequence(void)
{
    assign(one, v1);
    add(v1, one, v2);
    incr(v2);
    status(A);
    obspower(40);
    decpower(21);
    delay(d1);
    status(B);
    obspwrf(3010);
    decpwrf(2445);
    decshaped_pulse("MRExcite", 48e-6, v1, rof1, rof2);
    delay(d2);
    simpulse(pw, 5.5e-6, v2, two, rof1, rof2);
    obspower(tpwr);
    decpower(dpwr);
    status(C);
    shaped_pulse("MRExcite", 64e-6, oph, rof1, rof2);
}
