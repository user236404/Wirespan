// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

// Turns the article page on screen into `update.html` in place, changing
// only what differs. Run by `article_renderer::update_in_place` in
// Viaduct's own script world; the page's own JavaScript stays off, and the
// page's content policy still applies to everything put in here.
//
// `update.html` is the whole page, as `load_html` would get it.
// Returns "stale" when the page on screen isn't the one Viaduct loaded
// last (that one is still loading): the caller then loads it whole.
// Otherwise "changed", or "same" when nothing but
// the feed's icon and the link addresses differ.
(update) => {
    const loaded = document.querySelector('meta[name="viaduct-load"]');
    const style = document.querySelector("head > style");
    if (loaded?.content !== update.load || document.readyState === "loading" || !style) {
        return "stale";
    }

    const next = new DOMParser().parseFromString(update.html, "text/html");
    // The page on screen has no scripts: WebKit drops them as it parses.
    next.querySelectorAll("script").forEach((script) => script.remove());
    next.body.normalize();
    document.body.normalize();

    // The page keeps the address of the article it was loaded with, so
    // spell out links that are relative to it ("#fn1", "") on both sides.
    // Not a link with nothing in it: nobody can click it, and a theme
    // hides its line by the empty address.
    const spellOut = (page, address) => {
        for (const link of page.querySelectorAll("a[href]")) {
            const href = link.getAttribute("href");
            if (href !== "" || link.hasChildNodes()) {
                link.setAttribute("href", address(link, href));
            }
        }
    };
    spellOut(document, (link) => link.href);
    spellOut(next, (_, href) => URL.parse(href, update.base)?.href ?? "about:blank");

    let changed = false;

    // Images are swapped, not retargeted: an <img> given a new address
    // shows the old picture until the new one arrives.
    const replaced = (node) => node.nodeName === "IMG";
    const isArticleText = (element) => element.matches(".articleBody, .article-body");

    const patch = (from, to) => {
        for (const { name } of [...from.attributes]) {
            if (!to.hasAttribute(name)) {
                from.removeAttribute(name);
            }
        }
        for (const { name, value } of to.attributes) {
            if (from.getAttribute(name) !== value) {
                from.setAttribute(name, value);
            }
        }
        const before = [...from.childNodes];
        const after = [...to.childNodes];
        const sameShape =
            before.length === after.length &&
            before.every((node, i) => node.nodeName === after[i].nodeName);
        const sameChildren = sameShape && before.every((node, i) => node.isEqualNode(after[i]));
        if (sameChildren) {
            return;
        }
        if (!sameShape || isArticleText(to)) {
            changed = true;
            from.replaceChildren(...after);
            return;
        }
        before.forEach((node, i) => {
            if (node.isEqualNode(after[i])) {
                return;
            }
            if (node.nodeType !== Node.ELEMENT_NODE) {
                changed = true;
                node.data = after[i].data;
            } else if (replaced(node)) {
                node.replaceWith(after[i]);
            } else {
                patch(node, after[i]);
            }
        });
    };

    const nextStyle = next.querySelector("head > style").textContent;
    if (style.textContent !== nextStyle) {
        changed = true;
        style.textContent = nextStyle;
    }
    document.title = next.title;
    patch(document.body, next.body);

    if (update.toTop && changed) {
        getSelection().removeAllRanges();
        // Also stops a scroll still running in the article before.
        scrollTo({ top: 0, left: 0, behavior: "instant" });
    }
    return changed ? "changed" : "same";
}
