#include <standard.h>

void pulsesequence(void)
{
    static int observe[4] = {0, 2, 1, 3};
    static int decouple[4] = {2, 0, 3, 1};
    static int shaped[4] = {1, 3, 2, 0};

    settable(t1, 4, observe);
    settable(t2, 4, decouple);
    settable(t3, 4, shaped);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, t1, rof1, rof2);
    decpower(21.0);
    decrgpulse(8e-6, t2, 2e-6, 2e-6);
    shaped_pulse("MRExcite", 44e-6, t3, 3e-6, 3e-6);
    rgpulse(0.5 * pw, t1, rof1, rof2);
    status(C);
}
