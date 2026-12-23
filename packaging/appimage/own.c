/* Loaded into Obsidra when it runs from the AppImage: every program it starts, by whatever library, gets the environment
 * back that the system had. AppRun keeps X as OBSIDRA_WAS_X, or says OBSIDRA_NOT_X when there was none. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <spawn.h>
#include <string.h>
#include <unistd.h>

extern char **environ;
#define WAS "OBSIDRA_WAS_"
#define NOT "OBSIDRA_NOT_"
#define LEN (sizeof WAS - 1)

static int count(char *const *env) {
    int n = 0;
    while (env && env[n]) n++;
    return n;
}

static int kept(char *const *env, const char *name, size_t len) {
    for (; *env; env++)
        if ((!strncmp(*env, WAS, LEN) || !strncmp(*env, NOT, LEN)) && !strncmp(*env + LEN, name, len) && (*env)[LEN + len] == '=') return 1;
    return 0;
}

/* No memory is asked for: this may run between fork and exec. */
static char **clean(char **out, char *const *env) {
    static const char *const runtime[] = {"APPDIR=", "APPIMAGE=", "ARGV0=", "OWD="};
    int n = 0, inside = 0;
    for (char *const *e = env; e && *e; e++) inside |= !strncmp(*e, WAS "OBSIDRA_BUNDLE=", LEN + 15) || !strncmp(*e, NOT "OBSIDRA_BUNDLE=", LEN + 15);
    for (char *const *e = env; e && *e; e++) {
        const char *equals = strchr(*e, '=');
        int skip = 0;
        if (inside) {
            for (int i = 0; i < 4; i++) skip |= !strncmp(*e, runtime[i], strlen(runtime[i]));
            skip |= !strncmp(*e, NOT, LEN) || (equals && kept(env, *e, equals - *e));
        }
        if (!skip) out[n++] = !strncmp(*e, WAS, LEN) ? *e + LEN : *e;
    }
    out[n] = NULL;
    return out;
}
#define CLEAN(env) clean(__builtin_alloca((count(env) + 1) * sizeof(char *)), env)

static int (*real_execve)(const char *, char *const *, char *const *);
static int (*real_execvpe)(const char *, char *const *, char *const *);
static int (*real_spawn)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const *, char *const *);
static int (*real_spawnp)(pid_t *, const char *, const posix_spawn_file_actions_t *, const posix_spawnattr_t *, char *const *, char *const *);

__attribute__((constructor)) static void find(void) {
    real_execve = dlsym(RTLD_NEXT, "execve");
    real_execvpe = dlsym(RTLD_NEXT, "execvpe");
    real_spawn = dlsym(RTLD_NEXT, "posix_spawn");
    real_spawnp = dlsym(RTLD_NEXT, "posix_spawnp");
}

int execve(const char *file, char *const *argv, char *const *env) { return real_execve(file, argv, CLEAN(env)); }
int execv(const char *file, char *const *argv) { return real_execve(file, argv, CLEAN(environ)); }
int execvpe(const char *file, char *const *argv, char *const *env) { return real_execvpe(file, argv, CLEAN(env)); }
int execvp(const char *file, char *const *argv) { return real_execvpe(file, argv, CLEAN(environ)); }
int posix_spawn(pid_t *pid, const char *file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const *argv, char *const *env) { return real_spawn(pid, file, actions, how, argv, CLEAN(env)); }
int posix_spawnp(pid_t *pid, const char *file, const posix_spawn_file_actions_t *actions, const posix_spawnattr_t *how, char *const *argv, char *const *env) { return real_spawnp(pid, file, actions, how, argv, CLEAN(env)); }
