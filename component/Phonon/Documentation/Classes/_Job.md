# _Job

Internal by convention. The handle `cs.Phonon.TTS` returns for an asynchronous job.

The native process writes the job's status to `jobs/<id>.json` atomically (temporary file and
rename) after every event; `status()` reads it. `cancel()` creates `control/cancel-<id>`,
which the process polls between audio chunks; the job then ends as `cancelled`. If the process
exits without a final status, the job fails with `process_terminated`, keeping its exit code and
stderr in `error.details`.

| Member | Meaning |
| --- | --- |
| `id`, `mode` | Job ID (32 hex characters) and `file`, `device` or `both` |
| `ok`, `value`, `error` | Whether the job started; a job that could not start is already `failed` |
| `status()` | Latest status object (`state`, `stage`, `finished`, timings, `error`, `result`) |
| `isFinished()` | True in `completed`, `cancelled` or `failed` |
| `wait(seconds)` | Result envelope, or error `timeout` (the job continues) |
| `cancel()`, `stop()` | Request cancellation; returns immediately |
| `result()` | Result envelope, or error `not_finished` |
