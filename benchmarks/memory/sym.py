import sys,bisect,subprocess,collections,re
prof,exe=sys.argv[1:3]
nm=subprocess.run(["nm","-C","--defined-only",exe],capture_output=True,text=True).stdout
S=sorted((int(l.split(" ",2)[0],16),re.sub(r"::h[0-9a-f]{16}$","",l.split(" ",2)[2])) for l in nm.splitlines() if len(l.split(" ",2))==3 and l.split(" ",2)[1] in "tTwW")
A=[a for a,_ in S]
L=open(prof).read().splitlines(); base=int(L[0].split()[1].split("-")[0],16)
print(L[1])
def name(a):
    a-=base
    if a<0 or a>A[-1]+10**6: return "?"
    return S[bisect.bisect(A,a-1)-1][1]
skip=re.compile(r"^(<?alloc::|<?core::|<?std::|__rust|_rjem|<?serde|<?hashbrown|\?|<?indexmap|<?bytes|<.* as (core|alloc|serde))")
for col,title in ((0,"LIVE AT END"),(1,"AT PEAK"),(2,"TOTAL ALLOCATED")):
    leaf,incl,tot=collections.Counter(),collections.Counter(),0
    for l in L[2:]:
        p=l.split(); w=int(p[col])
        if w<=0: continue
        tot+=w; fs=[name(int(x,16)) for x in p[3:]]
        own=[f for f in fs if not skip.match(f)]
        leaf[" < ".join(f[:110] for f in own[:3]) or (fs[0][:100] if fs else "?")]+=w
        for f in set(own): incl[f]+=w
    print(f"\n== {title} {tot/2**20:.1f} MiB\n-- by site"); [print(f"{v/2**20:8.1f} {k}") for k,v in leaf.most_common(28)]
    print("-- inclusive"); [print(f"{v/2**20:8.1f} {k[:150]}") for k,v in incl.most_common(60)]
