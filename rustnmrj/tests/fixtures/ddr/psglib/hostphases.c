#include <standard.h>

void pulsesequence(void)
{
    static int observe[4] = {0, 2, 0, 2};
    static int dec[4] = {1, 3, 1, 3};

    settable(t1, 4, observe);
    settable(t2, 4, dec);
    status(A);
    delay(d1);
    status(B);
    txphase(t1);
    decphase(t2);
    obspwrf(1100);
    xmtron();
    delay(6e-6);
    xmtroff();
    decpower(19.0);
    decpwrf(700);
    decon();
    delay(7e-6);
    decoff();
    rgpulse(pw, zero, rof1, rof2);
    status(C);
}
