// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

#ifndef RUSTNMRJ_SOLIDSTANDARD_H
#define RUSTNMRJ_SOLIDSTANDARD_H

#include "standard.h"
#include "soliddutycycle.h"
#include "soliddseq.h"
#include "solidelements.h"
#include "solidcontact.h"
#include "solidmpseqs.h"
#include "solidpulses.h"
#include "solidhhdec.h"
#include "solidobjects.h"
#include "string.h"

/* The two-channel 400-MR has no amplifiers on RF3 or RF4. */
static inline void _blank34(void) {}
static inline void _unblank34(void) {}

#endif
