#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <errno.h>
extern void *__libc_malloc(size_t),*__libc_calloc(size_t,size_t),*__libc_realloc(void*,size_t),*__libc_memalign(size_t,size_t); extern void __libc_free(void*);
#define D 40
#define NS (1<<18)
#define NP (1<<20)
#define STEP 16384
typedef struct{uint64_t h;long live,peak,cum;int n;void*f[D];}Site; static Site *S; static int sn;
typedef struct{void*p;uint32_t s;uint32_t w;}Ent; static Ent*T;
static long live,peak,total; static pthread_mutex_t mu=PTHREAD_MUTEX_INITIALIZER; static int ready;
static __thread long left __attribute__((tls_model("initial-exec")))=STEP; static __thread int in __attribute__((tls_model("initial-exec")));
static _Atomic unsigned char *bits;
static inline uint32_t hp(void*p){uint64_t x=(uint64_t)p>>4;x*=0x9E3779B97F4A7C15ull;return x>>44;}
static void add(void*p,size_t z){ if(!ready||!p||in) return; left-=z; if(left>0) return; long w=((-left)/STEP+1)*STEP; left+=w; in=1; int e=errno; void*f[D+3]; int n=backtrace(f,D+3); n-=2; if(n<1)n=1; if(n>D)n=D;
 uint64_t h=1469598103934665603ull; for(int i=0;i<n;i++){h^=(uint64_t)f[i+2];h*=1099511628211ull;}
 pthread_mutex_lock(&mu); uint32_t k=h&(NS-1); while(S[k].h&&S[k].h!=h)k=(k+1)&(NS-1); if(!S[k].h){ if(sn<NS*3/4){S[k].h=h;S[k].n=n;memcpy(S[k].f,f+2,n*sizeof*f);sn++;} else {pthread_mutex_unlock(&mu);in=0;return;} }
 S[k].live+=w;S[k].cum+=w;live+=w;total+=w; if(live>peak*103/100){peak=live;for(int i=0;i<NS;i++)S[i].peak=S[i].live;}
 uint32_t q=hp(p); while(T[q].p&&T[q].p!=(void*)1)q=(q+1)&(NP-1); T[q].p=p;T[q].s=k;T[q].w=w; atomic_fetch_add(&bits[hp(p)],1); pthread_mutex_unlock(&mu); errno=e; in=0; }
static void del(void*p){ if(!ready||!p) return; if(!bits[hp(p)]) return; pthread_mutex_lock(&mu); uint32_t q=hp(p); while(T[q].p){ if(T[q].p==p){Site*s=&S[T[q].s]; s->live-=T[q].w; live-=T[q].w; T[q].p=(void*)1; atomic_fetch_sub(&bits[hp(p)],1); break;} q=(q+1)&(NP-1);} pthread_mutex_unlock(&mu);}
void*malloc(size_t n){void*p=__libc_malloc(n);add(p,n);return p;}
void free(void*p){del(p);__libc_free(p);}
void*calloc(size_t a,size_t b){void*p=__libc_calloc(a,b);add(p,a*b);return p;}
void*realloc(void*o,size_t n){del(o);void*p=__libc_realloc(o,n);add(p,n);return p;}
int posix_memalign(void**r,size_t a,size_t n){void*p=__libc_memalign(a,n);if(!p)return ENOMEM;*r=p;add(p,n);return 0;}
void*aligned_alloc(size_t a,size_t n){void*p=__libc_memalign(a,n);add(p,n);return p;}
void prof_dump(void){ in=1; char o[512]; snprintf(o,512,"%s.prof",getenv("MEMCTL")); FILE*f=fopen(o,"w"); FILE*m=fopen("/proc/self/maps","r"); char l[512]; while(fgets(l,512,m)) if(strstr(l,"/norn\n")){fprintf(f,"base %s",l);break;} fclose(m); pthread_mutex_lock(&mu); fprintf(f,"totals %ld %ld %ld\n",live,peak,total); for(int i=0;i<NS;i++) if(S[i].h){fprintf(f,"%ld %ld %ld",S[i].live,S[i].peak,S[i].cum); for(int j=0;j<S[i].n;j++)fprintf(f," %lx",(long)S[i].f[j]); fputc('\n',f);} pthread_mutex_unlock(&mu); fclose(f); in=0;}
void prof_reset(void){ pthread_mutex_lock(&mu); peak=0; pthread_mutex_unlock(&mu);}
__attribute__((constructor)) static void i(void){ in=1; void*f[4]; backtrace(f,4); S=__libc_calloc(NS,sizeof*S);T=__libc_calloc(NP,sizeof*T);bits=__libc_calloc(1<<20,1); in=0; if(getenv("MEMCTL"))ready=1;}
