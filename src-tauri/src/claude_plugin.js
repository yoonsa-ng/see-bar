// Added by See Bar. After each reply, passes this session's Claude plan
// usage (5-hour and weekly percent used, reset times) to the See Bar
// sidebar on this PC. It reads nothing else and sends nothing online.
// To remove it: See Bar -> Claude plan -> Disconnect Claude Code.
const EXE = "__SEE_BAR_EXE__"
const MINUTE = 60_000

let last = 0

export const register = on => {
  on('session.measure', async ($, e, next) => {
    // When a limit moved, else at most once a minute to keep "as of" fresh.
    if (e.changed.includes('rateLimits') || Date.now() - last > MINUTE) {
      last = Date.now()
      const rate_limits = {}
      for (const w of e.rateLimits) {
        const resets = w.resetsAt ? Date.parse(w.resetsAt) / 1000 : NaN
        rate_limits[w.kind] = { used_percentage: w.percentUsed, resets_at: Number.isFinite(resets) ? resets : null }
      }
      try {
        await $.process.run([EXE, '--statusline'], { stdin: JSON.stringify({ rate_limits }), timeoutMs: 5000 })
      } catch {
        // See Bar was moved or uninstalled: nothing to tell.
      }
    }
    return next(e)
  })
}
