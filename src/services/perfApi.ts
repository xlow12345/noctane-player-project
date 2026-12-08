import { invoke } from "@tauri-apps/api/core";

/** Send a performance event to the Rust backend for persistent logging. */
export function perfLogEvent(
  opId: string,
  provider: string | null,
  event: string,
  details: string | null = null
): void {
  void invoke("perf_log_event", { req: { op_id: opId, provider, event, details } });
}

/** Write an artwork diagnostic entry to the persistent artwork-debug.log file. */
export function artworkLogWrite(stage: string, details: string): void {
  void invoke("artwork_log_write", { req: { stage, details } });
}

/** Open the artwork debug log file in the system's default text editor. */
export function artworkLogOpen(): Promise<string> {
  return invoke<string>("artwork_log_open");
}

/** Export the performance log as a readable diagnostics text file. */
export function perfLogExport(): Promise<string> {
  return invoke<string>("perf_log_export");
}
