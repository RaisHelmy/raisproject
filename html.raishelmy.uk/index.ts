import page from "./index.html";

const FILE = "tokentitans.tar.gz";

export default {
  async fetch(req: Request, env: { FILES: R2Bucket }): Promise<Response> {
    const url = new URL(req.url);
    if (url.pathname === "/" || url.pathname === "/index.html") {
      return new Response(page, { headers: { "content-type": "text/html; charset=utf-8" } });
    }
    if (url.pathname === `/${FILE}`) {
      const head = await env.FILES.head(FILE);
      if (!head) return new Response("Not found", { status: 404 });
      const headers = new Headers({
        "content-type": "application/gzip",
        "content-disposition": `attachment; filename="${FILE}"`,
        "accept-ranges": "bytes",
        etag: head.httpEtag,
      });
      if (req.method === "HEAD") {
        headers.set("content-length", String(head.size));
        return new Response(null, { headers });
      }
      const obj = await env.FILES.get(FILE, { range: req.headers, onlyIf: req.headers });
      if (!obj) return new Response("Not found", { status: 404 });
      if (!("body" in obj)) return new Response(null, { status: 304, headers });
      const r = (obj as any).range;
      if (r && "offset" in r) {
        const start = r.offset ?? 0, len = r.length ?? obj.size - start;
        headers.set("content-range", `bytes ${start}-${start + len - 1}/${obj.size}`);
        headers.set("content-length", String(len));
        return new Response(obj.body, { status: 206, headers });
      }
      headers.set("content-length", String(obj.size));
      return new Response(obj.body, { headers });
    }
    return new Response("Not found", { status: 404 });
  },
};
