#include <standard.h>

void pulsesequence(void)
{
    initval(4.0, v1);
    status(A);
    delay(d1);
    status(B);
    decpower(20);
    decpwrf(850);
    decprgon("waltz16", 24e-6, 90.0);
    decon();
    delay(33e-6);
    starthardloop(v1);
        rgpulse(pw, two, 2e-6, 2e-6);
        delay(25e-6);
    endhardloop();
    delay(127e-6);
    decprgoff();
    decoff();
    obspower(21);
    obspwrf(1350);
    xmtron();
    obsprgon("MRMod", 18e-6, 45.0);
    delay(351e-6);
    obsprgoff();
    xmtroff();
    obspower(tpwr);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
