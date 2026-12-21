// Local replay only. A single video-only Jackstay publication survives a
// change of camera owners. The launcher passes read ends, never pixels.
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <jackstay_handshake.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <zlib.h>

enum { Capacity = 1280*720*4 };
typedef struct {
  int fd;
  unsigned generation, width, height, used, rate;
  uint64_t since;
  unsigned char rgba[Capacity];
} Stream;

static uint64_t now(void)
{
  return clock_gettime_nsec_np(CLOCK_MONOTONIC) / 1000;
}

static void retire(Stream *s)
{
  if(s->fd >= 0) close(s->fd);
  s->fd = -1;
  s->used = 0;
}

static int publish(ft_cpu_producer *producer, Stream *s)
{
  static uint64_t seq;
  ft_acquired_frame_descriptor desc = {.sequence = seq+1, .width = s->width, .height = s->height,
    .stride = s->width*4, .pixel_format = FT_PIXEL_FORMAT_RGBA8_UNORM};
  uint64_t cursor;
  uint64_t submitted = now();
  ft_status status = ft_cpu_producer_publish(producer, &desc, s->rgba, s->used, &cursor);
  if(status == FT_STATUS_DROPPED) return 0;
  assert(status == FT_STATUS_OK);
  seq++;
  printf("frame %llu %u %u %u %08lx %llu\n", (unsigned long long)seq, s->generation,
         s->width, s->height, crc32(0, s->rgba, s->used), (unsigned long long)submitted);
  s->used = 0;
  return 1;
}

// Trusted local stream. Each fresh grant has a strictly increasing ID.
// Retiring a candidate must never affect the current grant or vice versa.
static int command(Stream *active, Stream *pending, int *clear)
{
  static unsigned latest;
  unsigned args[4];
  struct iovec iov = {args, sizeof(args)};
  union { struct cmsghdr align; char bytes[CMSG_SPACE(sizeof(int))]; } control;
  struct msghdr msg = {.msg_iov=&iov, .msg_iovlen=1, .msg_control=control.bytes, .msg_controllen=sizeof(control)};
  ssize_t len = recvmsg(0, &msg, MSG_WAITALL);
  if(len == 0) return 0;
  assert(len == sizeof(args) && !(msg.msg_flags & (MSG_TRUNC|MSG_CTRUNC)));
  struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
  if(!c) {
    if(active->fd >= 0 && args[0] == active->generation) {
      retire(active);
      *clear = 1;
    }
    if(pending->fd >= 0 && args[0] == pending->generation) retire(pending);
    printf("retire %u\n", args[0]);
    return 1;
  }
  assert(c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS && c->cmsg_len == CMSG_LEN(sizeof(int)));
  int fd;
  memcpy(&fd, CMSG_DATA(c), sizeof(fd));
  if(args[0] <= latest || !args[1] || args[1] > 1280 || !args[2] || args[2] > 720 || !args[3] || args[3] > 60) {
    close(fd);
    printf("denied %u\n", args[0]);
    return 1;
  }
  latest = args[0];
  retire(pending);
  assert(fcntl(fd, F_SETFL, O_NONBLOCK) == 0);
  pending->fd = fd;
  pending->generation = latest;
  pending->width = args[1];
  pending->height = args[2];
  pending->rate = args[3];
  pending->since = now();
  printf("pending %u\n", latest);
  return 1;
}

static void pump(ft_cpu_producer *producer, ft_cpu_setup_server *media, ft_affordances_producer *feedback)
{
  static Stream streams[2];
  Stream *active = streams, *pending = streams+1;
  active->fd = pending->fd = -1;
  uint64_t next = 0;
  int clear = 0;
  for(;;) {
    ft_status status = ft_cpu_setup_server_poll(media);
    if(status == FT_STATUS_OK) break;
    assert(status == FT_STATUS_DRAINING);
    ft_affordances_event *event = NULL;
    while(ft_affordances_producer_poll(feedback, &event) == FT_STATUS_OK)
      ft_affordances_event_destroy(&event);
    struct pollfd fds[3] = {{0,POLLIN,0}, {pending->fd,POLLIN,0}, {active->fd,POLLIN,0}};
    if(now() < next) fds[1].fd = fds[2].fd = -1;
    int n = poll(fds, 3, 5);
    if(n < 0 && errno == EINTR) continue;
    assert(n >= 0);
    if(fds[0].revents) {
      if(!command(active, pending, &clear)) {
        retire(active);
        retire(pending);
        break;
      }
      continue;
    }
    // Loss and revocation replace the last pixels even when the next
    // candidate has not yet completed a single frame.
    if(clear) {
      active->generation = 0;
      active->used = active->width*active->height*4;
      memset(active->rgba, 0, active->used);
      for(unsigned i=3; i<active->used; i+=4) active->rgba[i]=255;
      if(publish(producer, active)) clear = 0;
      else usleep(5000);
      continue;
    }
    for(int i=1; i<=2; i++) {
      Stream *s = i==1 ? pending : active;
      if(s->fd < 0) continue;
      unsigned size = s->width*s->height*4;
      int lost = now()-s->since > (i==1 ? 10000000u : 2000000u);
      if(!lost && fds[i].revents && s->used < size) {
        ssize_t got = read(s->fd, s->rgba+s->used, size-s->used);
        if(got > 0) s->used += (unsigned)got;
        else if(!got || (errno != EAGAIN && errno != EINTR)) lost = 1;
      }
      if(lost) {
        printf("lost %u %u\n", s->generation, s->used);
        retire(s);
        if(i==2) clear = 1;
      } else if(s->used == size && now() >= next) {
        if(!publish(producer, s)) { next = now()+5000; break; }
        if(i==1) {
          retire(active);
          pending = active;
          active = s;
        }
        active->since = now();
        next = active->since + 1000000/active->rate;
        break;
      }
    }
  }
  retire(active);
  retire(pending);
}

int main(int argc, char **argv)
{
  assert(argc == 2 && ft_abi_version() == FT_ABI_VERSION);
  signal(SIGPIPE, SIG_IGN);
  umask(0077);
  setbuf(stdout, NULL);
  struct sockaddr_un addr = {.sun_family = AF_UNIX};
  assert(strlen(argv[1]) < sizeof(addr.sun_path));
  strcpy(addr.sun_path, argv[1]);
  int listener = socket(AF_UNIX, SOCK_STREAM, 0);
  assert(listener >= 0 && !bind(listener,(struct sockaddr *)&addr,sizeof(addr)) && !listen(listener,1));
  puts("ready");
  int fd = accept(listener, NULL, NULL);
  assert(fd >= 0);
  close(listener);
  unlink(argv[1]);
  ft_local_connection *conn = NULL;
  ft_track_offer offers[] = {
    {.id=1,.kind=FT_TRACK_KIND_VIDEO,.label="default",.direction=FT_TRACK_FROM_SOURCE},
    {.id=3,.kind=FT_TRACK_KIND_AFFORDANCES,.label="default",.direction=FT_TRACK_BOTH}};
  ft_track_admission admissions[2];
  ft_input_server *input = NULL;
  ft_affordances_producer *feedback = NULL;
  ft_cpu_producer_config config = {6, 2, 1, 2, Capacity, 32*1024*1024, 5000000000ull};
  ft_cpu_producer *producer = NULL;
  ft_cpu_setup_server *media = NULL;
  size_t count = 0;
  assert(ft_local_connection_adopt(&fd, &conn) == FT_STATUS_OK);
  assert(ft_handshake_accept_local(&conn,"Camera",FT_CLOCK_DOMAIN_UNKNOWN,offers,2,NULL,0,NULL,
                                    admissions,&count,&input,&feedback,NULL) == FT_STATUS_OK);
  assert(!input && feedback && count == 2);
  assert(ft_cpu_producer_create(&config,&producer) == FT_STATUS_OK);
  assert(ft_cpu_producer_serve_local(producer,&conn,&media) == FT_STATUS_OK);
  puts("connected 2");
  pump(producer,media,feedback);
  puts("host closed");
  ft_affordances_producer_destroy(&feedback);
  ft_cpu_setup_server_destroy(&media);
  for(int i=0; i<2000; i++) {
    ft_status status = ft_cpu_producer_destroy(&producer);
    if(status == FT_STATUS_OK) { puts("drained"); return 0; }
    assert(status == FT_STATUS_DRAINING);
    usleep(5000);
  }
  return 1;
}
