// Test-only pointer for verify-ingress-groups.py. See docs/design/overview-stack.md.
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

global int wh_trial_pipe = -1;

internal void
wh_trial_window(RD_WindowState *ws)
{
  // The client owns exactly one disposable window. No system events
  // leave the process. Placement reads wake an otherwise idle window.
  rd_state->frame_replay.events=(UI_EventList){0};
  struct { U32 down; F32 x,y; } edge={0};
  ssize_t n=read(wh_trial_pipe,&edge,sizeof(edge));
  if(n<=0){return;}
  if(n!=sizeof(edge) || edge.down>1){abort_self(2);}
  Vec2F32 p=v2f32(edge.x,edge.y);
  rd_state->frame_replay.mouse=p;
  UI_Event event={.kind=edge.down ? UI_EventKind_Press : UI_EventKind_Release,
                  .key=WM_Key_LeftMouseButton,.pos=p,.timestamp_us=now_time_us()};
  ui_event_list_push(rd_frame_arena(),&rd_state->frame_replay.events,&event);
  fprintf(stderr,"Trial pointer down=%u x=%.1f y=%.1f\n",edge.down,edge.x,edge.y);
  rd_request_frame();
}

internal void
wh_trial_init(CmdLine *cmd)
{
  char *path=getenv("WH_TRIAL_POINTER");
  if(!path){return;}
  if(rd_state->frame_replay.prepare_window || !cmd_line_has_flag(cmd,str8_lit("user")) ||
     !cmd_line_has_flag(cmd,str8_lit("project")) || !cmd_line_has_flag(cmd,str8_lit("andamento_socket")))
  {abort_self(2);}
  wh_trial_pipe=open(path,O_RDONLY|O_NONBLOCK|O_CLOEXEC|O_NOFOLLOW);
  struct stat st={0};
  if(wh_trial_pipe<0 || fstat(wh_trial_pipe,&st) || !S_ISFIFO(st.st_mode) || st.st_uid!=getuid())
  {abort_self(2);}
  rd_state->frame_replay.suppress_input=1;
  rd_state->frame_replay.inject_input=1;
  rd_state->frame_replay.mouse=v2f32(-1000,-1000);
  rd_state->frame_replay.prepare_window=wh_trial_window;
}
