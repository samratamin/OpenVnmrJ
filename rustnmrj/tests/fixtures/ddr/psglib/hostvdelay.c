// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>
#include <string.h>

static int delays[] = {160, 320, 640, 960};

void pulsesequence(void)
{
    char receiver[MAXSTR];
    getstr("tn", receiver);
    char channel[MAXSTR];
    strcpy(channel, "C13");
    if (strlen(channel) != 3 || strcmp(channel, receiver) != 0)
        abort_message("Expected the saved carbon profile");
    settable(t7, 4, delays);
    getelem(t7, ct, v4);

    _unblank34();
    delay(d1);
    rgpulse(pw, zero, rof1, rof2);
    vdelay(NSEC, v4);
    vdelay(USEC, two);
    _blank34();
    startacq(5.0e-6);
    acquire(np, 1.0 / sw);
    endacq();
}
