(() => {
    if (window !== window.top) return;

    const limit = 40;
    const maxMessage = 1000;
    const entries = [];
    let dropped = 0;
    const stringify = JSON.stringify.bind(JSON);
    const slice = Function.call.bind(String.prototype.slice);
    const push = Function.call.bind(Array.prototype.push);
    const shift = Function.call.bind(Array.prototype.shift);
    const text = value => {
        if (typeof value === "string") return slice(value, 0, maxMessage);
        if (value instanceof Error) {
            const message = `${value.name}: ${slice(value.message, 0, maxMessage)}`;
            const stack = slice(value.stack || "", 0, maxMessage);
            return slice(stack.startsWith(message) ? stack : `${message}\n${stack}`, 0, maxMessage);
        }
        if (typeof value === "object" && value !== null) return "[object]";
        return String(value);
    };
    const record = (kind, message) => {
        if (entries.length === limit) {
            shift(entries);
            dropped = Math.min(dropped + 1, Number.MAX_SAFE_INTEGER);
        }
        const bounded = slice(message, 0, maxMessage).replace(/[\uD800-\uDFFF]/gu, "\uFFFD");
        push(entries, { kind, message: bounded });
    };
    const error = console.error;
    console.error = function (...args) {
        try { record("console.error", args.slice(0, 8).map(text).join(" ")); } catch (_) {}
        return Reflect.apply(error, this, args);
    };
    window.addEventListener("error", event => {
        if (event instanceof ErrorEvent && event.isTrusted) {
            record("exception", text(event.error || event.message));
        } else if (event.isTrusted && event.target instanceof Element) {
            const source = event.target.currentSrc || event.target.src || event.target.href;
            if (!source) return;
            try {
                const url = new URL(source);
                if (url.protocol === "http:" || url.protocol === "https:") {
                    record("resource", `Could not load ${event.target.localName}: ${url.origin}${url.pathname}`);
                }
            } catch (_) {}
        }
    }, true);
    window.addEventListener("unhandledrejection", event => {
        if (event instanceof PromiseRejectionEvent) record("unhandledrejection", text(event.reason));
    });
    Object.defineProperty(window, "__parapiReadConsoleErrors", {
        value: () => stringify({ errors: entries, dropped }),
    });
})();
