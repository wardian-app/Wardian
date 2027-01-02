import fs from "node:fs";
import path from "node:path";
import { lockHolderAlive, readHomeLock } from "./sessionHome.mjs";

/**
 * Give each Windows driver/app session a fresh WebView2 profile inside its
 * claimed home. The child-only override replaces Tauri's shared LocalData
 * default without changing the parent environment or deleting any profile.
 */
export function nativeSessionEnvironment({ home, runId, env = process.env, platform = process.platform }) {
  const childEnv = { ...env, WARDIAN_HOME: home, WARDIAN_E2E_NATIVE_HOME: home,
    ...(runId ? { WARDIAN_E2E_RUN_ID: runId } : {}) };
  if (platform !== "win32") return childEnv;

  const owner = readHomeLock(home);
  if (!runId || owner?.runId !== runId || !lockHolderAlive(owner.pid)) {
    throw new Error("Refusing to create a WebView2 profile without a live owned native home lock");
  }
  const realHome = fs.realpathSync(home);
  const profile = fs.mkdtempSync(path.join(realHome, ".webview2-"));
  const owned = {
    WARDIAN_HOME: realHome,
    WARDIAN_E2E_NATIVE_HOME: realHome,
    WARDIAN_E2E_RUN_ID: runId,
    WEBVIEW2_USER_DATA_FOLDER: profile,
    XDG_CONFIG_HOME: privateXdgHome(env, "XDG_CONFIG_HOME", realHome, ".config"),
    XDG_STATE_HOME: privateXdgHome(env, "XDG_STATE_HOME", realHome, ".local", "state"),
  };
  // Windows environment names are case-insensitive, including inherited aliases.
  for (const key of Object.keys(childEnv)) {
    if (Object.hasOwn(owned, key.toUpperCase())) delete childEnv[key];
  }
  Object.assign(childEnv, owned);
  return childEnv;
}

function privateXdgHome(env, name, home, ...fallback) {
  const values = Object.keys(env).filter((key) => key.toUpperCase() === name);
  const value = values.length === 1 ? env[values[0]] : undefined;
  if (value && path.isAbsolute(value)) {
    const relative = path.relative(home, value);
    if (!path.isAbsolute(relative) && relative !== ".." && !relative.startsWith(`..${path.sep}`)) {
      return path.join(home, relative);
    }
  }
  return path.join(home, ...fallback);
}

/** EdgeDriver selects its own temporary profile unless this capability is set. */
export function nativeSessionOptions({ appPath, platform = process.platform, ...options }) {
  const env = nativeSessionEnvironment({ ...options, platform });
  return {
    env,
    tauriOptions: {
      application: appPath,
      ...(platform === "win32"
        ? { webviewOptions: { userDataFolder: env.WEBVIEW2_USER_DATA_FOLDER } }
        : {}),
    },
  };
}
