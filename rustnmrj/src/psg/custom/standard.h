// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

/* The VNMR PSG functions currently provided by RustNMRJ's C runtime. */
#ifndef RUSTNMRJ_STANDARD_H
#define RUSTNMRJ_STANDARD_H

#define MAXSTR 256
#define PI 3.14159265358979323846

typedef int codeint;
enum { A, B, C };
enum { ct = 2, ctss = 9, oph = 13, id2 = 23, zero = 26, one = 27, two = 28, three = 29 };
enum {
    v1 = 30, v2, v3, v4, v5, v6, v7, v8, v9, v10, v11, v12, v13, v14,
    v15, v16, v17, v18, v19, v20, v21, v22, v23, v24, v25, v26, v27,
    v28, v29, v30, v31, v32, v33, v34, v35, v36, v37, v38, v39, v40, v41, v42
};
enum {
    t1 = 128, t2, t3, t4, t5, t6, t7, t8, t9, t10, t11, t12, t13, t14, t15,
    t16, t17, t18, t19, t20, t21, t22, t23, t24, t25, t26, t27, t28, t29, t30,
    t31, t32, t33, t34, t35, t36, t37, t38, t39, t40, t41, t42, t43, t44, t45,
    t46, t47, t48, t49, t50, t51, t52, t53, t54, t55, t56, t57, t58, t59, t60
};

extern double d1, d2, d3, d4, pw, p1, rof1, rof2, alfa, at;
extern double nt, np, sw, sw1, tpwr, dpwr, dpwr2, sfrq, dfrq, dfrq2, tof, dof, dof2;
extern double satdly, satfrq, satpwr, ni;
extern int phase1, d2_index, NUMch;
extern unsigned int ix;
extern char dm[MAXSTR], dmm[MAXSTR], dm2[MAXSTR], dmm2[MAXSTR], satmode[MAXSTR];

double getval(const char *name);
double getvalnwarn(const char *name);
void getstrnwarn(const char *name, char result[MAXSTR]);
#ifndef CURRENT
#define CURRENT 1
#endif
int var_active(const char *name, int tree);
#define isactive(name) var_active((name), CURRENT)
int S_getarray(const char *name, double *values, int bytes);
#define getarray(name, values) S_getarray((name), (values), sizeof(values))
void getstr(const char *name, char result[MAXSTR]);
int isarry(char *parameter);
void rcvrstepsize(double step);
void rcvrphase(codeint register_index);
int getflag(const char *name);
void settable(codeint table, int count, const int *values);
int loadtable(const char *name);
void tsadd(codeint table, int value, int modulus);
void tssub(codeint table, int value, int modulus);
void tsmult(codeint table, int value, int modulus);
void tsdiv(codeint table, int value, int modulus);
void ttadd(codeint table, codeint value, int modulus);
void ttsub(codeint table, codeint value, int modulus);
void ttmult(codeint table, codeint value, int modulus);
void ttdiv(codeint table, codeint value, int modulus);
void getelem(codeint table, codeint index, codeint destination);
void putelem(codeint table, codeint index, codeint value);
void getTabSkip(codeint table, codeint index, codeint destination);
void setreceiver(codeint table);
void assign(codeint source, codeint destination);
void add(codeint left, codeint right, codeint destination);
void sub(codeint left, codeint right, codeint destination);
void mod2(codeint source, codeint destination);
void mod4(codeint source, codeint destination);
void mult(codeint left, codeint right, codeint destination);
void divn(codeint left, codeint right, codeint destination);
void modn(codeint left, codeint right, codeint destination);
void dbl(codeint source, codeint destination);
void hlv(codeint source, codeint destination);
void incr(codeint variable);
void decr(codeint variable);
void initval(double value, codeint variable);
void F_initval(double value, codeint variable);
int loop(codeint count, codeint counter);
void endloop(codeint counter);
int rlloop(int repetitions, codeint count, codeint counter);
void rlendloop(codeint counter);
void starthardloop(codeint count);
void rotorsync(codeint count);
void xgate(double count);
enum { NSEC = 1, USEC, MSEC, SEC };
void vdelay(int units, codeint variable);
void endhardloop(void);
void ifzero(codeint register_index);
void ifmod2zero(codeint register_index);
void elsenz(codeint register_index);
void endif(codeint register_index);
void txphase(codeint phase);
void decphase(codeint phase);
void dec2phase(codeint phase);
void obsstepsize(double step);
void decstepsize(double step);
void dec2stepsize(double step);
void xmtrphase(codeint phase);
void dcplrphase(codeint phase);
void dcplr2phase(codeint phase);
void obsprgon(const char *name, double width90, double resolution);
void obsprgoff(void);
void spinlock(const char *name, double width90, double resolution, codeint phase, int cycles);
void decspinlock(const char *name, double width90, double resolution, codeint phase, int cycles);
void decprgon(const char *name, double width90, double resolution);
void decprgoff(void);
void dec2prgon(const char *name, double width90, double resolution);
void dec2prgoff(void);
void xmtron(void);
void xmtroff(void);
void decon(void);
void decoff(void);
void dec2on(void);
void dec2off(void);
void status(int block);
void statusdelay(int block, double seconds);
void rcvron(void);
void rcvroff(void);
void splineon(int line);
void splineoff(int line);
#define sp1on() splineon(1)
#define sp2on() splineon(2)
#define sp3on() splineon(3)
#define sp4on() splineon(4)
#define sp5on() splineon(5)
#define sp6on() splineon(6)
#define sp1off() splineoff(1)
#define sp2off() splineoff(2)
#define sp3off() splineoff(3)
#define sp4off() splineoff(4)
#define sp5off() splineoff(5)
#define sp6off() splineoff(6)
void startacq(double delay);
void acquire(double points, double dwell);
void endacq(void);
void delay(double seconds);
void hsdelay(double seconds);
void obspwrf(double amplitude);
void decpwrf(double amplitude);
void dec2pwrf(double amplitude);
void vobspwrf(codeint amplitude);
void vdecpwrf(codeint amplitude);
void vobspwrfstepsize(double step);
void vdecpwrfstepsize(double step);
void obspower(double power);
void decpower(double power);
void dec2power(double power);
void obsoffset(double offset);
void decoffset(double offset);
void dec2offset(double offset);
void obsblank(void);
void obsunblank(void);
void decblank(void);
void decunblank(void);
void dec2blank(void);
void dec2unblank(void);
void dec3blank(void);
void dec3unblank(void);
void putCmd(const char *literal, ...);
void zgradpulse(double amplitude, double duration);
void rgradient(char axis, double amplitude);
void pulse(double width, codeint phase);
void rgpulse(double width, codeint phase, double before, double after);
void decrgpulse(double width, codeint phase, double before, double after);
void dec2rgpulse(double width, codeint phase, double before, double after);
#define dec2pulse(width, phase) dec2rgpulse((width), (phase), 0.0, 0.0)
#define decpulse(width, phase) decrgpulse((width), (phase), 0.0, 0.0)
void simpulse(double observe_width, double decoupler_width,
              codeint observe_phase, codeint decoupler_phase,
              double before, double after);
void simshaped_pulse(const char *observe, const char *decoupler,
                     double observe_width, double decoupler_width,
                     codeint observe_phase, codeint decoupler_phase,
                     double before, double after);
void sim3pulse(double observe_width, double first_width, double second_width,
               codeint observe_phase, codeint first_phase, codeint second_phase,
               double before, double after);
void sim3shaped_pulse(const char *observe, const char *first_dec, const char *second_dec,
                      double observe_width, double first_width, double second_width,
                      codeint observe_phase, codeint first_phase, codeint second_phase,
                      double before, double after);
void shaped_pulse(const char *name, double width, codeint phase,
                  double before, double after);
void decshaped_pulse(const char *name, double width, codeint phase,
                     double before, double after);
void dec2shaped_pulse(const char *name, double width, codeint phase,
                      double before, double after);
#define dec2shapedpulse(name, width, phase, before, after) \
    dec2shaped_pulse((name), (width), (phase), (before), (after))
#define shapedpulse(name, width, phase, before, after) \
    shaped_pulse((name), (width), (phase), (before), (after))
#define decshapedpulse(name, width, phase, before, after) \
    decshaped_pulse((name), (width), (phase), (before), (after))
#define simshapedpulse(obs, dec, obs_width, dec_width, obs_phase, dec_phase, before, after) \
    simshaped_pulse((obs), (dec), (obs_width), (dec_width), (obs_phase), (dec_phase), (before), (after))
void abort_message(const char *message, ...);

#endif
