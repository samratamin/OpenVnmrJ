#include <standard.h>

void pulsesequence(void)
{
    loadtable("MRReadback");
    tsadd(t1, 1, 4);
    getelem(t1, ctss, v1);
    getelem(t2, ct, v2);
    setreceiver(t3);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, v1, rof1, rof2);
    decrgpulse(2*pw, v2, rof1, rof2);
    status(C);
}
