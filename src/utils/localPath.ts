/** For display and local links only. Keep raw filesystem paths intact for IPC. */
export function localFileLink(raw: string): string {
  let path = raw.trim().split("#")[0] ?? "";
  if (/^file:\/\//i.test(path)) {
    path = path.slice(7);
    if (/^localhost\//i.test(path)) path = path.slice("localhost".length);
    if (path && !path.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(path)) path = "//" + path;
  }
  path = path.replace(/^\/(?=[A-Za-z]:[\\/])/, "");
  try {
    return decodeURIComponent(path);
  } catch {
    return path;
  }
}

export function displayPath(path: string): string {
  return (/^file:\/\//i.test(path) ? localFileLink(path) : path).replace(/\\/g, "/");
}
