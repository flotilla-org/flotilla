"""Temporary: makes one variant of the skipped-frames check or the app."""
import sys, subprocess
D='wheelhouse/native/src/uishell/uishell_presentation_diagnostics.c'; C='wheelhouse/native/src/shell/shell_core.c'
subprocess.run(['git','checkout','-q','HEAD','--',D,C],check=True)
v=sys.argv[1]
def sub(p,a,b):
    s=open(p).read(); assert s.count(a)==1,(a,s.count(a)); open(p,'w').write(s.replace(a,b))
MUTE='r_mtl_window_from_handle(rd_state->first_window_state->r)->display_delegate->window = '
UN=MUTE+'r_mtl_window_from_handle(rd_state->first_window_state->r);'
loop='  while(now_time_us() < end) { update(); }\n  [timer invalidate];\n'
if v=='old-quiet':
    s=open('.github/tmp/old.c').read(); assert s.count(loop)==1
    open(D,'w').write(s.replace(loop,'  '+MUTE+'0;\n'+loop+'  '+UN+'\n'))
if v=='new-quiet': sub(D,loop,'  '+MUTE+'0;\n'+loop+'  '+UN+'\n')
if v=='new-starved': sub(D,loop,'  if(wakes) { '+MUTE+'0; }\n'+loop+'  '+UN+'\n')
if v=='new-quiet-once': sub(D,loop,'  local_persist U64 runs = 0; runs += 1;\n  if(runs <= 2) { '+MUTE+'0; }\n'+loop+'  '+UN+'\n')
if v=='new-early': sub(C,'if(pumped && (any_ready || !any_pending)) { break; }','if(pumped && (any_ready || !any_pending || events.count != 0)) { break; }')
