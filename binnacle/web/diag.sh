# mode rounds: each a cold start of the servers and the browser
browser=$1
round() { # name, fresh cache?, busy loops, env
  echo "DIAG round $1"
  [ "$2" = fresh ] && export XDG_CACHE_HOME=$(mktemp -d)
  hogs=; for i in $(seq $3); do (while :; do :; done) & hogs="$hogs $!"; done
  env $4 playwright test e2e/about-verbs.spec.ts --project=$browser --ignore-snapshots
  [ -n "$hogs" ] && kill $hogs
}
for i in 1 2 3 4; do round "old,fresh,busy $i" fresh 8 A=1; round "new,fresh,busy $i" fresh 8 NEW=1; done
for i in 1 2; do round "old,fresh,idle $i" fresh 0 A=1; round "old,kept,busy $i" kept 8 A=1; done
round "old,HOLD" kept 0 HOLD=6000; round "new,HOLD" kept 0 "NEW=1 HOLD=6000"
exit 1
