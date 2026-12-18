/* Math for libopus on wasm32: the wasm instructions where they exist,
   the rest from Rust's `libm` (src/wasm_libc.rs). */
#ifndef HEARTH_MATH_H
#define HEARTH_MATH_H
#define M_PI 3.14159265358979323846
#define HUGE_VALF __builtin_huge_valf()
#define INFINITY __builtin_inff()
#define NAN __builtin_nanf("")
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define signbit(x) __builtin_signbit(x)

static inline float fabsf(float x) { return __builtin_fabsf(x); }
static inline double fabs(double x) { return __builtin_fabs(x); }
static inline float sqrtf(float x) { return __builtin_sqrtf(x); }
static inline double sqrt(double x) { return __builtin_sqrt(x); }
static inline float floorf(float x) { return __builtin_floorf(x); }
static inline double floor(double x) { return __builtin_floor(x); }
static inline float ceilf(float x) { return __builtin_ceilf(x); }
static inline double ceil(double x) { return __builtin_ceil(x); }
static inline float truncf(float x) { return __builtin_truncf(x); }
static inline float fminf(float a, float b) { return __builtin_fminf(a, b); }
static inline float fmaxf(float a, float b) { return __builtin_fmaxf(a, b); }
static inline double fmin(double a, double b) { return __builtin_fmin(a, b); }
static inline double fmax(double a, double b) { return __builtin_fmax(a, b); }
/* round to nearest even, like the default FE_TONEAREST mode */
static inline float rintf(float x) { return __builtin_rintf(x); }
static inline double rint(double x) { return __builtin_rint(x); }
static inline long lrintf(float x) { return (long)__builtin_rintf(x); }
static inline long lrint(double x) { return (long)__builtin_rint(x); }
static inline float roundf(float x) { return __builtin_roundf(x); }
static inline double round(double x) { return __builtin_round(x); }

float expf(float x);    double exp(double x);
float logf(float x);    double log(double x);
float log10f(float x);  double log10(double x);
float log2f(float x);   double log2(double x);
float powf(float x, float y); double pow(double x, double y);
float sinf(float x);    double sin(double x);
float cosf(float x);    double cos(double x);
float tanf(float x);    double tan(double x);
float tanhf(float x);   double tanh(double x);
float atanf(float x);   double atan(double x);
float atan2f(float y, float x); double atan2(double y, double x);
float acosf(float x);   double acos(double x);
float asinf(float x);   double asin(double x);
float exp2f(float x);   double exp2(double x);
float fmodf(float x, float y); double fmod(double x, double y);
#endif
