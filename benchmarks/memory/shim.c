#define _GNU_SOURCE
#include <malloc.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
extern void prof_dump(void) __attribute__((weak)); extern void prof_reset(void) __attribute__((weak));
static void *loop(void *a){
  char path[512]; snprintf(path,512,"%s.in",getenv("MEMCTL")); char out[512]; snprintf(out,512,"%s.out",getenv("MEMCTL"));
  sigset_t s; sigfillset(&s); pthread_sigmask(SIG_BLOCK,&s,0);
  for(;;){ int f=open(path,O_RDONLY); if(f<0) return 0; char b[16]={0}; ssize_t n=read(f,b,15); close(f); if(n<=0) continue;
    if(b[0]=='t') malloc_trim(0); if(b[0]=='d'&&prof_dump) prof_dump(); if(b[0]=='r'&&prof_reset) prof_reset();
    struct mallinfo2 m=mallinfo2();
    char o[256]; int l=snprintf(o,256,"{\"arena\":%zu,\"mmap\":%zu,\"used\":%zu,\"free\":%zu}\n",m.arena,m.hblkhd,m.uordblks,m.fordblks);
    int g=open(out,O_WRONLY); if(g>=0){ if(write(g,o,l)){} close(g);} }
}
__attribute__((constructor)) static void init(void){ if(getenv("MEMCTL")){ pthread_t t; pthread_attr_t at; pthread_attr_init(&at); pthread_attr_setstacksize(&at,131072); pthread_create(&t,&at,loop,0);} }
