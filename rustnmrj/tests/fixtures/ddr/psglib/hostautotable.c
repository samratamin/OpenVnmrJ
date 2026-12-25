#include <standard.h>

void pulsesequence(void)
{
    loadtable("MRAutoCycle");
    setreceiver(t3);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, t1, rof1, rof2);
    rgpulse(2*pw, t1, rof1, rof2);
    decrgpulse(pw, t2, rof1, rof2);
    status(C);
}
