#include <standard.h>

void pulsesequence(void)
{
    mod2(ct, v1);
    incr(v1);
    status(A);
    delay(d1);
    status(C);
    decpower(20);
    decpwrf(850);
    decprgon("waltz16", 24e-6, 90.0);
    starthardloop(v1);
        rgpulse(pw, two, 2e-6, 2e-6);
        delay(25e-6);
    endhardloop();
    delay(17e-6);
    startacq(4e-6);
    acquire(np, 1.0/sw);
    endacq();
    decprgoff();
    delay(31e-6);
}
