#ifndef SHIKI_HOST_NET_H
#define SHIKI_HOST_NET_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Host operations with a protocol, a database or a device (ADR 0349). They
 * extend shiki_host_tasks.h: same version, same status codes.
 *
 * `begin` starts one operation. Its arguments are borrowed until it returns;
 * whatever the operation needs later is copied before that. The operation
 * then belongs to the calling task: `op_wait` it, read `op_reply`, `op_drop`
 * it exactly once. Dropping a pending operation cancels it and frees its
 * buffers before the call returns. Policy checks happen in `begin`, before
 * any I/O. Every output is required: a null one returns ARGUMENT, as does an
 * impossible `args`, and nothing starts or is lost. */
#ifndef SHIKI_HOST_V2_TEXT
#define SHIKI_HOST_V2_TEXT
/* Both headers define it, because each can be used alone. */
typedef struct { const uint8_t *data; uint64_t len; } ShikiHostV2Text;
#endif

/* A typed SQL value: a parameter, or one cell of a row. */
#define SHIKI_CELL_NULL 0u
#define SHIKI_CELL_INT 1u   /* also a Char of a row */
#define SHIKI_CELL_REAL 2u
#define SHIKI_CELL_BOOL 3u
#define SHIKI_CELL_TEXT 4u
#define SHIKI_CELL_BYTES 5u
#define SHIKI_CELL_TIME 6u  /* milliseconds since the Unix epoch */
#define SHIKI_CELL_END 7u   /* ends the parameters of one statement */
typedef struct {
    uint32_t kind, reserved;
    int64_t number;
    double real;
    ShikiHostV2Text text;
} ShikiHostV2Cell;

/* The field an operation reads depends on the parameter's type. `text` is a
 * String or the bytes of an Array[Int]; null data with a length means that
 * an element was outside 0..255. `items` and `cells` hold `count` entries;
 * headers are names and values in turn, and an item may also be the bytes of
 * an Array[Int]. `number` holds the bits of an F64. */
typedef struct {
    uint64_t handle;
    int64_t number;
    ShikiHostV2Text text;
    const ShikiHostV2Text *items;
    const ShikiHostV2Cell *cells;
    uint64_t count;
} ShikiHostV2Arg;

typedef struct {
    uint32_t some, reserved; /* Some of an optional result, or a Bool */
    int64_t number;
    uint64_t handle;         /* owned by the caller from here on */
    const ShikiHostV2Text *parts;
    uint64_t count;
    ShikiHostV2Text body;
} ShikiHostV2Reply;

typedef struct ShikiHostV2Op ShikiHostV2Op;
/* `cancel` is null or the flag of `task`, and outlives the operation. */
typedef uint32_t ShikiHostV2Begin(uint64_t task, const uint32_t *cancel, const ShikiHostV2Arg *args, uint64_t count, ShikiHostV2Op **out);
/* The whole policy document and the directory its paths refer to. FAILED:
 * `error` is a text that stays valid. At most once per process. */
typedef uint32_t ShikiHostV2Policy(ShikiHostV2Text json, ShikiHostV2Text base, ShikiHostV2Text *error);

/* OK: finished. BUSY: only with `suspend`, `task` is registered as a waiter
 * and must suspend. CLOSED: the task was cancelled while it waited here. */
uint32_t shiki_host_v2_op_wait(ShikiHostV2Op *op, uint64_t task, uint32_t suspend);
/* OK or FAILED with the text `error`. The views end with the operation. */
uint32_t shiki_host_v2_op_reply(ShikiHostV2Op *op, ShikiHostV2Reply *out, ShikiHostV2Text *error);
/* `rows` rows with one cell per field of the schema, in its order, or one per
 * element of the tuples that the operation answers. */
uint32_t shiki_host_v2_op_rows(const ShikiHostV2Op *op, const ShikiHostV2Cell **cells, uint64_t *rows);
void shiki_host_v2_op_drop(ShikiHostV2Op *op);
uint32_t shiki_host_v2_resource_release(uint64_t handle);
/* Live resources and operations. */
uint32_t shiki_host_v2_resource_counters(uint64_t *resources, uint64_t *operations);

/* Feature `net`. */
ShikiHostV2Policy shiki_host_v2_net_policy;
ShikiHostV2Begin shiki_host_v2_dns_resolve;
ShikiHostV2Begin shiki_host_v2_tcp_exchange, shiki_host_v2_tcp_connect;
ShikiHostV2Begin shiki_host_v2_tcp_read, shiki_host_v2_tcp_recv, shiki_host_v2_tcp_recv_text;
ShikiHostV2Begin shiki_host_v2_tcp_send, shiki_host_v2_tcp_close;
ShikiHostV2Begin shiki_host_v2_tcp_chunks, shiki_host_v2_tcp_next;
ShikiHostV2Begin shiki_host_v2_tcp_read_exact;
/* A TCP listener (ADR 0377). tcp_unlisten closes it. */
ShikiHostV2Begin shiki_host_v2_tcp_listen, shiki_host_v2_tcp_accept;
ShikiHostV2Begin shiki_host_v2_tcp_address, shiki_host_v2_tcp_unlisten;
/* `Io` on a TCP stream. io_scan reads a line, or through a delimiter. */
ShikiHostV2Begin shiki_host_v2_io_read, shiki_host_v2_io_scan, shiki_host_v2_io_flush;
ShikiHostV2Begin shiki_host_v2_udp_bind, shiki_host_v2_udp_send, shiki_host_v2_udp_receive;
ShikiHostV2Begin shiki_host_v2_udp_address, shiki_host_v2_udp_close;

/* Feature `tls`. */
ShikiHostV2Policy shiki_host_v2_tls_policy;
ShikiHostV2Begin shiki_host_v2_tcp_connect_tls;

/* Feature `http`. http_scope answers the event of SHIKI_GROUP_UNTIL. */
ShikiHostV2Begin shiki_host_v2_http_get, shiki_host_v2_http_request;
ShikiHostV2Begin shiki_host_v2_http_connect, shiki_host_v2_http_send;
ShikiHostV2Begin shiki_host_v2_http_protocol, shiki_host_v2_http_disconnect;
ShikiHostV2Begin shiki_host_v2_http_listen, shiki_host_v2_http_accept, shiki_host_v2_http_respond;
ShikiHostV2Begin shiki_host_v2_http_close, shiki_host_v2_http_shutdown, shiki_host_v2_http_drain;
ShikiHostV2Begin shiki_host_v2_http_worker_limit, shiki_host_v2_http_scope;
/* Streamed bodies (ADR 0383), which the Io entries read and write as any TCP
 * stream. http_stream_accept answers its second handle in `number`. */
ShikiHostV2Begin shiki_host_v2_http_stream_send, shiki_host_v2_http_stream_start;
ShikiHostV2Begin shiki_host_v2_http_stream_finish, shiki_host_v2_http_stream_listen;
ShikiHostV2Begin shiki_host_v2_http_stream_accept, shiki_host_v2_http_stream_respond;
ShikiHostV2Begin shiki_host_v2_http_stream_end, shiki_host_v2_http_stream_abort;
/* HTTP server extensions (ADR 0392): remote peer address, per-server limits
 * and timeout configuration, and same-port HTTP/1.1 -> WebSocket upgrade. */
ShikiHostV2Begin shiki_host_v2_http_remote_addr, shiki_host_v2_http_configure_server;
ShikiHostV2Begin shiki_host_v2_http_listen_with, shiki_host_v2_http_upgrade_websocket;

/* Feature `https`. */
ShikiHostV2Begin shiki_host_v2_https_get, shiki_host_v2_https_request;
ShikiHostV2Begin shiki_host_v2_https_connect, shiki_host_v2_https_listen;
ShikiHostV2Begin shiki_host_v2_https_listen_with, shiki_host_v2_https_stream_listen;

/* Feature `websocket`; the `_tls` operations also need `tls`. */
ShikiHostV2Begin shiki_host_v2_websocket_exchange;
ShikiHostV2Begin shiki_host_v2_websocket_connect, shiki_host_v2_websocket_accept;
ShikiHostV2Begin shiki_host_v2_websocket_connect_tls, shiki_host_v2_websocket_accept_tls;
ShikiHostV2Begin shiki_host_v2_websocket_send_text, shiki_host_v2_websocket_send_binary;
ShikiHostV2Begin shiki_host_v2_websocket_recv, shiki_host_v2_websocket_recv_text;
ShikiHostV2Begin shiki_host_v2_websocket_recv_binary;
ShikiHostV2Begin shiki_host_v2_websocket_messages, shiki_host_v2_websocket_next;
ShikiHostV2Begin shiki_host_v2_websocket_close;

/* Feature `sql`. These finish inside `begin`. SHIKI_CELL_END follows the
 * parameters of each statement of a transaction. `number` of a typed one is 1
 * when each list is a single value, so that they also form one list. The last argument of a query
 * is its row schema: the record's name, then one line per field in storage
 * order with `?` when it accepts NULL, a type letter (i f b s c y t) and
 * the field's name. */
ShikiHostV2Policy shiki_host_v2_sql_policy;
ShikiHostV2Begin shiki_host_v2_sql_query_int, shiki_host_v2_sql_query, shiki_host_v2_sql_query_params;
ShikiHostV2Begin shiki_host_v2_sql_transaction, shiki_host_v2_sql_transaction_params;

/* Feature `db`. */
ShikiHostV2Policy shiki_host_v2_db_policy;
ShikiHostV2Begin shiki_host_v2_db_query, shiki_host_v2_db_execute;
ShikiHostV2Begin shiki_host_v2_db_begin, shiki_host_v2_db_query_in, shiki_host_v2_db_execute_in;
ShikiHostV2Begin shiki_host_v2_db_commit, shiki_host_v2_db_rollback;

/* Feature `http2`: a client of the operations of `http`. */
ShikiHostV2Begin shiki_host_v2_http2_connect;

/* Feature `http3`. */
ShikiHostV2Policy shiki_host_v2_http3_policy;
ShikiHostV2Begin shiki_host_v2_http3_request;

/* Feature `eventstore`. These finish inside `begin`. append and load answer
 * one row at most, read and subscribe a list, keys `parts`. */
ShikiHostV2Policy shiki_host_v2_event_policy;
ShikiHostV2Begin shiki_host_v2_event_append, shiki_host_v2_event_read;
ShikiHostV2Begin shiki_host_v2_event_subscribe, shiki_host_v2_event_save, shiki_host_v2_event_load;
ShikiHostV2Begin shiki_host_v2_event_put, shiki_host_v2_event_get;
ShikiHostV2Begin shiki_host_v2_event_remove, shiki_host_v2_event_keys;

/* Feature `smtp`. */
ShikiHostV2Policy shiki_host_v2_smtp_policy;
ShikiHostV2Begin shiki_host_v2_smtp_send;

/* Feature `serial`. These finish inside `begin`. */
ShikiHostV2Policy shiki_host_v2_serial_policy;
ShikiHostV2Begin shiki_host_v2_serial_open, shiki_host_v2_serial_open_with;
ShikiHostV2Begin shiki_host_v2_serial_read, shiki_host_v2_serial_write, shiki_host_v2_serial_close;

/* Feature `rpc`, permitted by the policy of `net`. The program converts the
 * parameters to JSON and the JSON of the result back. The last argument is
 * the text of a failed conversion, or empty: a call that is not permitted
 * reports that first. */
ShikiHostV2Begin shiki_host_v2_rpc_call_int, shiki_host_v2_rpc_call, shiki_host_v2_rpc_call_json;

/* Feature `webrtc`. */
ShikiHostV2Policy shiki_host_v2_webrtc_policy;
ShikiHostV2Begin shiki_host_v2_webrtc_loopback, shiki_host_v2_webrtc_loopback_bytes;

/* Feature `ai`. The last argument of generate and chat is the JSON schema of
 * the result type; they answer its JSON. tool takes the name, the input, the
 * schema of the arguments and three items per argument field: its name, its
 * type (Int F64 String Bool Char, or empty for any other) and its JSON key.
 * It answers one row, the JSON of the arguments and whether the policy
 * accepts their values. An embedding is a `body` of doubles, `number` in a
 * row. */
ShikiHostV2Policy shiki_host_v2_ai_policy;
ShikiHostV2Begin shiki_host_v2_ai_generate_int, shiki_host_v2_ai_generate;
ShikiHostV2Begin shiki_host_v2_ai_chat, shiki_host_v2_ai_tool;
ShikiHostV2Begin shiki_host_v2_ai_embed, shiki_host_v2_ai_embed_batch, shiki_host_v2_ai_rerank;
ShikiHostV2Begin shiki_host_v2_ai_stream, shiki_host_v2_ai_next, shiki_host_v2_ai_cancel;

#ifdef __cplusplus
}
#endif
#endif
