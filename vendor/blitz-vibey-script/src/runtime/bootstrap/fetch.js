    // blitz-reader fork: compact fetch (same surface as upstream).
    if (typeof globalThis.fetch !== "function") {
        class Headers {
            #m = new Map();
            constructor(init) {
                if (init instanceof Headers) for (const [k, v] of init) this.append(k, v);
                else if (Array.isArray(init)) for (const [k, v] of init) this.append(k, v);
                else if (init && typeof init === "object")
                    for (const k of Object.keys(init)) this.append(k, init[k]);
            }
            append(n, v) { const k = String(n).toLowerCase(), e = this.#m.get(k);
                this.#m.set(k, e === undefined ? String(v) : e + ", " + v); }
            set(n, v) { this.#m.set(String(n).toLowerCase(), String(v)); }
            get(n) { return this.#m.get(String(n).toLowerCase()) ?? null; }
            has(n) { return this.#m.has(String(n).toLowerCase()); }
            delete(n) { this.#m.delete(String(n).toLowerCase()); }
            forEach(cb, t) { for (const [k, v] of this) cb.call(t, v, k, this); }
            *entries() { yield* [...this.#m.entries()].sort((a, b) => a[0] < b[0] ? -1 : 1); }
            *keys() { for (const [k] of this.entries()) yield k; }
            *values() { for (const [, v] of this.entries()) yield v; }
            [Symbol.iterator]() { return this.entries(); }
        }
        class Response {
            #b; #used = false;
            constructor(body = null, init = {}) {
                this.#b = body == null ? "" : String(body);
                const status = init.status === undefined ? 200 : Number(init.status);
                if (!Number.isInteger(status) || status < 200 || status > 599)
                    throw new RangeError("The status provided (" + status + ") is outside the range [200, 599].");
                Object.defineProperties(this, {
                    status: { value: status, enumerable: true },
                    statusText: { value: init.statusText === undefined ? "" : String(init.statusText), enumerable: true },
                    headers: { value: new Headers(init.headers), enumerable: true },
                    url: { value: init.url === undefined ? "" : String(init.url), enumerable: true },
                    type: { value: "basic", enumerable: true },
                    redirected: { value: false, enumerable: true },
                });
            }
            get ok() { return this.status >= 200 && this.status <= 299; }
            get bodyUsed() { return this.#used; }
            #consume() { if (this.#used) return Promise.reject(new TypeError("body stream already read"));
                this.#used = true; return Promise.resolve(this.#b); }
            text() { return this.#consume(); }
            json() { return this.#consume().then(t => JSON.parse(t)); }
            arrayBuffer() { return this.#consume().then(t => new TextEncoder().encode(t).buffer); }
            clone() { if (this.#used) throw new TypeError("Response body is already used");
                return new Response(this.#b, { status: this.status, statusText: this.statusText,
                    headers: this.headers, url: this.url }); }
        }
        globalThis.Headers = Headers;
        globalThis.Response = Response;
        globalThis.fetch = function fetch(input, init) {
            return new Promise((resolve, reject) => {
                let url;
                try { url = input && typeof input === "object" && "url" in input
                    ? String(input.url) : String(input); }
                catch (e) { reject(e); return; }
                const method = String(init?.method ?? "GET").toUpperCase();
                if (method !== "GET" && method !== "HEAD") {
                    reject(new TypeError("fetch: only GET and HEAD requests are supported")); return;
                }
                try {
                    const [status, resolvedUrl, text] = __blitz_fetch_sync(url);
                    resolve(new Response(method === "HEAD" ? "" : text, { status,
                        statusText: status === 200 ? "OK" : status === 404 ? "Not Found" : "",
                        url: resolvedUrl }));
                } catch (e) { reject(e); }
            });
        };
    }
