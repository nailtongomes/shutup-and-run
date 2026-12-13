// Transport errors never contain a proxy's HTML or repeat a mutation.
export async function requestJson(path, options = {}, messages = {}) {
  const id = globalThis.crypto.randomUUID();
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 30000);
  const unknown = messages.unknown || "The result is unknown. Check the task state before trying again.";
  let response;
  const failure = (code, status = 0) => {
    const ray = response?.headers?.get("cf-ray");
    return { ok: false, status, data: {
      ok: false, code, error: `${code}${status ? ` (${status})` : ""}. ${unknown} [${id}${ray ? `; ${ray}` : ""}]`,
      request_id: id, cf_ray: ray || null, retryable: status === 0 || status === 429 || status >= 500 || code === "HTTP_NETWORK_ERROR" || code === "HTTP_TIMEOUT",
      safe_to_retry: (options.method || "GET") === "GET", outcome: "unknown",
    }, text: "" };
  };
  try {
    response = await fetch(path, { ...options, signal: controller.signal, headers: { ...options.headers, "x-request-id": id } });
    const text = await response.text();
    let data;
    try { data = text ? JSON.parse(text) : {}; } catch { return failure("HTTP_INVALID_RESPONSE", response.status); }
    if (!data || typeof data !== "object" || Array.isArray(data)) return failure("HTTP_INVALID_RESPONSE", response.status);
    if (typeof data.error === "string" && /<\s*(!doctype|html|head|body)\b/i.test(data.error)) data.error = `HTTP_UPSTREAM_ERROR. ${unknown}`;
    if (!response.ok && !data.error) data.error = `HTTP ${response.status}. ${unknown}`;
    data.request_id ||= response.headers.get("x-request-id") || id;
    data.cf_ray ||= response.headers.get("cf-ray");
    if (response.headers.has("retry-after")) data.retry_after ??= response.headers.get("retry-after");
    if (typeof data.error === "string") data.error = data.error.slice(0, 500);
    if (!response.ok) data.error = `${data.error} [${data.request_id}${data.cf_ray ? `; ${data.cf_ray}` : ""}]`;
    return { ok: response.ok && data.ok !== false, status: response.status, data, response, text: "" };
  } catch { return failure(controller.signal.aborted ? "HTTP_TIMEOUT" : "HTTP_NETWORK_ERROR", response?.status || 0); }
  finally { clearTimeout(timer); }
}
