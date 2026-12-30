    // blitz-reader fork: shims for APIs real bundles touch at startup but
    // blitz-vibey-script does not provide yet (measured: angular.dev dies
    // on `performance`, many sites on `localStorage`). In-memory/no-op
    // semantics are enough for extraction; installed only if missing.
    // This is a lazy chunk: it is evaluated on first access to any of
    // localStorage/sessionStorage/performance/matchMedia/the observers/
    // Worker, so pages that touch none of them pay nothing.
    function makeStorage() {
        var m = {};
        return {
            getItem: function (k) { return k in m ? m[k] : null; },
            setItem: function (k, v) { m[k] = String(v); },
            removeItem: function (k) { delete m[k]; },
            clear: function () { m = {}; },
            key: function (i) { return Object.keys(m)[i] || null; },
            get length() { return Object.keys(m).length; },
        };
    }
    var g = globalThis;
    if (!g.localStorage) g.localStorage = makeStorage();
    if (!g.sessionStorage) g.sessionStorage = makeStorage();
    if (!g.performance) {
        var t = Date.now();
        g.performance = {
            now: function () { return Date.now() - t; },
            timeOrigin: t,
        };
    }
    if (!g.matchMedia) {
        g.matchMedia = function (q) {
            return {
                matches: false,
                media: q,
                addEventListener: function () {},
                removeEventListener: function () {},
                addListener: function () {},
                removeListener: function () {},
                dispatchEvent: function () { return false; },
            };
        };
    }
    ["IntersectionObserver", "MutationObserver", "ResizeObserver"].forEach(
        function (n) {
            if (!g[n]) {
                g[n] = function () {
                    return {
                        observe: function () {},
                        unobserve: function () {},
                        disconnect: function () {},
                        takeRecords: function () { return []; },
                    };
                };
            }
        }
    );
    if (!g.Worker) {
        g.Worker = function () {
            return {
                postMessage: function () {},
                terminate: function () {},
                addEventListener: function () {},
                removeEventListener: function () {},
            };
        };
    }
