// One probe pass: try each protected location and log the result, with the
// process's responsible pid, so a run shows whose grant TCC consulted.
#include <dlfcn.h>
#include <errno.h>
#include <dirent.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <libproc.h>
#include <mach-o/dyld.h>

typedef pid_t (*responsible_fn)(pid_t);

static void path_of(pid_t pid, char *out, size_t len) {
    if (proc_pidpath(pid, out, (uint32_t)len) <= 0) snprintf(out, len, "?");
}

static void try_dir(FILE *log, const char *label, const char *path) {
    DIR *d = opendir(path);
    int err = d ? 0 : errno;
    if (d) {
        // Listing is what Files and Folders gates; opendir alone can succeed.
        errno = 0;
        while (readdir(d) != NULL) {}
        err = errno;
        closedir(d);
    }
    fprintf(log, "  %-10s %-60s %s\n", label, path, err ? strerror(err) : "ok");
}

static void try_file(FILE *log, const char *label, const char *path) {
    int fd = open(path, O_RDONLY);
    int err = fd < 0 ? errno : 0;
    if (fd >= 0) close(fd);
    fprintf(log, "  %-10s %-60s %s\n", label, path, err ? strerror(err) : "ok");
}

int main(int argc, char **argv) {
    const char *home = getenv("HOME");
    if (!home) return 2;
    const char *variant = getenv("TCCPROBE_VARIANT");
    if (!variant) variant = "unset";

    char logdir[PATH_MAX], logpath[PATH_MAX];
    snprintf(logdir, sizeof logdir, "%s/Library/Logs/tccprobe", home);
    mkdir(logdir, 0755);
    snprintf(logpath, sizeof logpath, "%s/%s.log", logdir, variant);
    FILE *log = argc > 1 && strcmp(argv[1], "--stdout") == 0 ? stdout : fopen(logpath, "a");
    if (!log) return 3;

    char self[PATH_MAX], parent[PATH_MAX], resp[PATH_MAX];
    uint32_t size = sizeof self;
    if (_NSGetExecutablePath(self, &size) != 0) snprintf(self, sizeof self, "?");
    path_of(getppid(), parent, sizeof parent);
    // Private but long-stable libsystem symbol; absent means "unknown", not an error.
    responsible_fn responsible = (responsible_fn)dlsym(RTLD_DEFAULT, "responsibility_get_pid_responsible_for_pid");
    pid_t rpid = responsible ? responsible(getpid()) : -1;
    if (rpid > 0) path_of(rpid, resp, sizeof resp); else snprintf(resp, sizeof resp, "unknown");

    time_t now = time(NULL);
    fprintf(log, "== %s variant=%s pid=%d", ctime(&now), variant, getpid());
    fprintf(log, "  self        %s\n  parent      %d %s\n  responsible %d %s\n", self, getppid(), parent, rpid, resp);

    char p[PATH_MAX];
    const char *dirs[][2] = {{"files", "Documents"}, {"files", "Desktop"}, {"files", "Downloads"}, {"fda", "Library/Mail"}};
    for (size_t i = 0; i < sizeof dirs / sizeof dirs[0]; i++) {
        snprintf(p, sizeof p, "%s/%s", home, dirs[i][1]);
        try_dir(log, dirs[i][0], p);
    }
    snprintf(p, sizeof p, "%s/Library/Safari/Bookmarks.plist", home);
    try_file(log, "fda", p);
    const char *volume = getenv("TCCPROBE_VOLUME");
    if (volume) try_dir(log, "volume", volume);

    // Variant D: a separately signed child (as flotillad spawns cleat) probes too.
    const char *child = getenv("TCCPROBE_CHILD");
    if (child && !getenv("TCCPROBE_IS_CHILD")) {
        fflush(log);
        pid_t pid = fork();
        if (pid == 0) {
            setenv("TCCPROBE_IS_CHILD", "1", 1);
            char v[256];
            snprintf(v, sizeof v, "%s-child", variant);
            setenv("TCCPROBE_VARIANT", v, 1);
            // Relative to this executable, since launchd plists cannot name the install path.
            char target[PATH_MAX];
            if (child[0] == '/') snprintf(target, sizeof target, "%s", child);
            else {
                snprintf(target, sizeof target, "%s", self);
                char *slash = strrchr(target, '/');
                if (slash) snprintf(slash + 1, sizeof target - (size_t)(slash + 1 - target), "%s", child);
            }
            execl(target, target, (char *)NULL);
            _exit(127);
        }
        if (pid > 0) waitpid(pid, NULL, 0);
    }
    if (log != stdout) fclose(log);
    return 0;
}
