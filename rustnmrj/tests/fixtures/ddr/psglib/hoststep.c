#include <standard.h>

void pulsesequence(void)
{
    int offsets[] = {13, 29, 61, 125};
    settable(t1, 4, offsets);
    initval(17.0, v12);
    status(A);
    delay(d1);
    status(B);
    obspower(44.0);
    decpower(26.0);
    obsstepsize(0.5);
    decstepsize(1.25);
    xmtrphase(t1);
    dcplrphase(v12);
    rgpulse(pw, one, rof1, rof2);
    decrgpulse(2.0 * pw, two, rof1, rof2);
    xmtrphase(zero);
    dcplrphase(zero);
    delay(d2);
    status(C);
}
