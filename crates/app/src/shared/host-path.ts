// The same extension runs in native sessions and in WSL. Ask the distro
// for its actual mount point, not necessarily /mnt/c.
async function hostPath(path: string, signal?: AbortSignal): Promise<string> {
	if (process.platform !== "linux") return path;
	const drivePath = path.replace(/^\\\\\?\\/, "");
	if (!/^[a-z]:[\\/]/i.test(drivePath)) return path;
	signal?.throwIfAborted();
	const result = await new Promise<string>((resolve, reject) => {
		execFile("/usr/bin/wslpath", ["-u", drivePath], { encoding: "utf8", signal }, (error, stdout) => {
			if (error) return reject(error);
			const translated = stdout.replace(/\r?\n$/, "");
			if (!translated.startsWith("/") || /[\0\r\n]/.test(translated)) return reject(new Error("wslpath returned no absolute path"));
			resolve(translated);
		});
	});
	signal?.throwIfAborted();
	return result;
}

/** Forward only the opaque session id when invoking the Windows app from WSL. */
function cursorEnv(app: string, agent: string) {
    const child = process.env?.GENTLE_PI_AGENTS_CHILD === "1";
    const id = process.env?.GENTLE_CURSOR_AGENT;
    const cursor = child ? (id?.startsWith("child-") ? id : "child-" + agent) : agent;
    const env = { ...process.env, GENTLE_CURSOR_AGENT: cursor };
    if (app !== APP) {
        const key = "GENTLE_CURSOR_AGENT/w";
        return { ...env, WSLENV: [process.env?.WSLENV, key].filter(Boolean).join(":") };
    }
    return env;
}

function launchError(app: string, error: (Error & { code?: unknown }) | null, stderr: string, tool: string): Error {
	if (app !== APP && error?.code === "ENOENT") {
		return new Error(`Cannot run ${app}. Check that the file exists and Windows interop is enabled in WSL.`);
	}
	return new Error(stderr.trim() || error?.message || `${tool} gave no answer`);
}
