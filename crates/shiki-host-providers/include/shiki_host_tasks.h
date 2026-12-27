#ifndef SHIKI_HOST_TASKS_H
#define SHIKI_HOST_TASKS_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Tasks and synchronization of Host Provider ABI v2 (ADR 0349, ADR 0352).
 * Status codes, handles and the version check are those of shiki_host_v2.h.
 *
 * No Slot, Header, Frame or Context crosses this boundary: the program owns
 * every `void *` and the provider passes it back unread. No callback runs
 * while the provider holds a lock. An error text is a static string. */
#define SHIKI_HOST_V2_ABI_VERSION 2u
#define SHIKI_HOST_V2_OK 0u
#define SHIKI_HOST_V2_ARGUMENT 2u
#define SHIKI_HOST_V2_INVALID 3u
#define SHIKI_HOST_V2_CLOSED 4u
#define SHIKI_HOST_V2_BUSY 5u   /* the task is registered as a waiter: suspend */
#define SHIKI_HOST_V2_FINISHED 6u
#define SHIKI_HOST_V2_FAILED 8u
/* A send at capacity 0: suspend as for BUSY, but the provider owns the
 * message. The task then asks for the result with a null item. Only channels
 * of shiki_host_v2_rendezvous_channel_new answer with it. */
#define SHIKI_HOST_V2_OFFERED 9u

/* What one poll of a task did. */
#define SHIKI_TASK_PENDING 0u
#define SHIKI_TASK_VALUE 1u
#define SHIKI_TASK_FAILED 2u    /* a failure the parent must report */
#define SHIKI_TASK_CANCELLED 3u /* stopped by a cancellation request */

/* The first poll receives the group index, or SHIKI_TASK_CANCEL (-1) if
 * cancelled before starting. In that case release resources without running
 * the body. Later polls receive SHIKI_TASK_RESUME or SHIKI_TASK_CANCEL. */
#define SHIKI_TASK_RESUME 0
#define SHIKI_TASK_CANCEL (-1)
#define SHIKI_TASK_NEVER UINT64_MAX

/* Task groups. */
#define SHIKI_GROUP_ALL 0u      /* every child, `width` at a time */
#define SHIKI_GROUP_SELECT 1u   /* the first child to finish */
#define SHIKI_GROUP_TIMEOUT 2u  /* one child, at most `nanos` */
#define SHIKI_GROUP_GUARD 3u    /* one child under a permit of `gate` */
#define SHIKI_GROUP_UNTIL 4u    /* one child until the server event `gate` ends */

typedef struct {
    /* `serial`: siblings run at the same time, so nested data parallelism
     * stays on this thread. `wake` is an absolute time or NEVER. */
    uint32_t (*poll)(void *data, uint64_t task, int64_t mode, uint32_t serial, uint64_t *wake);
    /* Standard output in task order. Nonzero reports a failed write. */
    uint32_t (*write)(const uint8_t *data, uint64_t len);
    /* A message or a stored state is no longer reachable. */
    void (*release)(void *data);
} ShikiHostV2Callbacks;

typedef struct { uint64_t handle, depth; } ShikiHostV2Edge;
/* On success and OFFERED the provider owns `data` and releases it exactly
 * once. On failure and BUSY the caller still owns it. */
typedef struct {
    void *data;
    uint64_t cost;
    const ShikiHostV2Edge *edges;
    uint64_t edge_count;
} ShikiHostV2Item;
/* A received message: read `data`, then drop `pin` exactly once. */
typedef struct { void *data; void *pin; } ShikiHostV2View;

typedef struct {
    uint64_t tasks, waiters, handles, items, timers; /* live */
    uint64_t workers; /* most tasks running at the same time */
    uint64_t threads; /* threads started */
} ShikiHostV2Counters;

uint32_t shiki_host_v2_abi_version(void);
uint32_t shiki_host_v2_check_abi(uint32_t expected);
uint32_t shiki_host_v2_close(uint64_t handle);
uint32_t shiki_host_v2_release(uint64_t handle);

/* workers == 0 selects one per available CPU, at most 64. The calling
 * thread becomes the root task. */
uint32_t shiki_host_v2_executor_open(const ShikiHostV2Callbacks *callbacks, uint32_t workers, uint64_t *root);
uint32_t shiki_host_v2_executor_close(uint64_t root);
uint32_t shiki_host_v2_counters(ShikiHostV2Counters *out);
uint64_t shiki_host_v2_now(void);

/* Children belong to the next group of `parent` and start when it suspends
 * or blocks. `cancel` is set to 1 when a running child must stop; it and
 * `data` stay valid until the parent has read the group's outcome. */
uint32_t shiki_host_v2_task_spawn(uint64_t parent, void *data, uint32_t *cancel);
uint32_t shiki_host_v2_task_group(uint64_t parent, uint32_t kind, uint64_t width, uint64_t nanos, uint64_t gate);
uint32_t shiki_host_v2_task_block(uint64_t task);
/* OK: `index` is the winner. FAILED: the child `index` failed. CLOSED: the
 * group ended with the text `error` and no value. */
uint32_t shiki_host_v2_task_outcome(uint64_t task, uint64_t *index, const char **error);
uint32_t shiki_host_v2_task_write(uint64_t task, const uint8_t *data, uint64_t len);

/* Capacity 1..1024. */
uint32_t shiki_host_v2_channel_new(int64_t capacity, uint64_t *out, const char **error);
/* Capacity 0..1024, for callers that handle OFFERED. At 0 a message only passes
 * from a waiting sender to a receiver, or from a sender to a waiting receiver.
 * Added to v2 later: a program that needs it does not link without it. */
uint32_t shiki_host_v2_rendezvous_channel_new(int64_t capacity, uint64_t *out, const char **error);
/* A null `item` asks for the result of the offer of this task: OK when it was
 * taken, OFFERED while it waits, else FAILED. */
uint32_t shiki_host_v2_channel_send(uint64_t task, uint64_t handle, const ShikiHostV2Item *item, uint32_t wait, const char **error);
/* `index` is the channel that answered. A null `data` with OK means closed. */
uint32_t shiki_host_v2_channel_recv(uint64_t task, const uint64_t *handles, uint64_t count, int64_t start, uint32_t wait, uint64_t *index, ShikiHostV2View *out, const char **error);
uint32_t shiki_host_v2_channel_state(uint64_t handle, uint64_t *len, uint32_t *closed);

uint32_t shiki_host_v2_topic_new(int64_t capacity, uint32_t watch, const ShikiHostV2Item *first, uint64_t *out, const char **error);
uint32_t shiki_host_v2_topic_send(uint64_t handle, const ShikiHostV2Item *item, int64_t *reached, const char **error);
uint32_t shiki_host_v2_topic_subscribe(uint64_t handle, uint64_t *out);
/* The current value of a watch, when its version is above `seen`. A null
 * `data` with OK means closed. */
uint32_t shiki_host_v2_watch_read(uint64_t task, uint64_t handle, int64_t seen, uint32_t wait, int64_t *version, ShikiHostV2View *out, const char **error);
/* `lagged` counts the messages this receiver missed. */
uint32_t shiki_host_v2_receiver_recv(uint64_t task, uint64_t handle, uint32_t wait, int64_t *lagged, ShikiHostV2View *out, const char **error);
void shiki_host_v2_item_drop(void *pin);

uint32_t shiki_host_v2_gate_new(int64_t permits, const ShikiHostV2Item *state, uint64_t *out, const char **error);
uint32_t shiki_host_v2_gate_read(uint64_t handle, ShikiHostV2View *out);
uint32_t shiki_host_v2_gate_write(uint64_t handle, const ShikiHostV2Item *item, const char **error);

uint32_t shiki_host_v2_atomic_new(int64_t bits, uint64_t *out);
uint32_t shiki_host_v2_atomic_load(uint64_t handle, int64_t *bits);
uint32_t shiki_host_v2_atomic_store(uint64_t handle, int64_t bits);
uint32_t shiki_host_v2_atomic_add(uint64_t handle, int64_t delta, int64_t *prior, const char **error);
uint32_t shiki_host_v2_atomic_exchange(uint64_t handle, int64_t current, int64_t next, uint32_t *changed);

/* WIT components (ADR 0365). Only a program that performs `Wit.call` or
 * `Wit.call_unit` refers to these.
 *
 * ARGUMENT refuses a null pointer and a text that cannot be read: `data` may
 * be null only if `len` is 0, and `len` is at most INT64_MAX (on a 32-bit
 * system INT32_MAX). Nothing has happened then, and an output is empty. */
#ifndef SHIKI_HOST_V2_TEXT
#define SHIKI_HOST_V2_TEXT
/* Both headers define it, because each can be used alone. */
typedef struct { const uint8_t *data; uint64_t len; } ShikiHostV2Text;
#endif
typedef struct {
    /* `types` is the signature of component.rs in shiki-host-providers.
     * `args` has the values of the arguments as data.rs in shiki-wit
     * describes them. The provider copies all of them. */
    ShikiHostV2Text world, function, types, args;
} ShikiHostV2ComponentCall;
/* The caller releases the bytes with `release(data, len)`. */
typedef struct {
    uint8_t *data;
    uint64_t len;
    void (*release)(uint8_t *, uint64_t);
} ShikiHostV2Bytes;
/* Reads `wit_modules` of the policy `document`, whose directory is that of
 * `path`, which is UTF-8 on Windows. ARGUMENT refuses the policy. Without a
 * policy every call fails. */
uint32_t shiki_host_v2_component_open(const ShikiHostV2Text *document, const ShikiHostV2Text *path, uint64_t timeout_ms);
/* The time limit begins here. The ticket is a handle: its release cancels
 * the call. So does the cancellation of a task that waits for it, at once and
 * not only when the cleanup of the task releases the ticket. */
uint32_t shiki_host_v2_component_begin(const ShikiHostV2ComponentCall *call, uint64_t *ticket);
/* OK and the result, FAILED and the text of the error, or BUSY. One poll gets
 * the result, and every later one FINISHED. */
uint32_t shiki_host_v2_component_poll(uint64_t task, uint64_t ticket, ShikiHostV2Bytes *out);
/* The scope of the owner of a `Wit.call` session ends. This does not wait, and
 * a session that has ended or never existed is no error. */
uint32_t shiki_host_v2_component_end(int64_t session);
/* Stops every call and ends the helpers, after the last task. */
uint32_t shiki_host_v2_component_close(void);
/* The provider starts processes, and not every system can make a pipe that
 * no other new process inherits. A program that starts some as well does so
 * between these two. BUSY means that the provider needed longer than
 * `timeout_ms`; `end` does not follow then. */
uint32_t shiki_host_v2_component_spawn_begin(uint64_t timeout_ms);
uint32_t shiki_host_v2_component_spawn_end(void);

#ifdef __cplusplus
}
#endif
#endif
