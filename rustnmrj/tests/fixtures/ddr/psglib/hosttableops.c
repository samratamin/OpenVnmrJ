// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    static int selection[] = {0, 1, 1, 0, 0, 1, 0, 1};
    static int phases[] = {0, 0, 2, 1, 3, 2, 3, 0};
    settable(t1, 8, selection);
    settable(t2, 8, phases);

    status(A);
    delay(d1);
    status(B);
    initval(1, v1);
    putelem(t2, ctss, v1);
    getelem(t2, ctss, v2);
    getTabSkip(t1, ctss, v3);
    getTabSkip(t2, ctss, v4);
    rgpulse(pw, v2, rof1, rof2);
    rgpulse(pw, v3, rof1, rof2);
    decrgpulse(pw, v4, rof1, rof2);
    setreceiver(t2);
    status(C);
}
