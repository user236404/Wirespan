// Copyright (c) 2026 Viaduct contributors
// Licensed under the MIT License. See LICENSE in the project root for details.

// The video player, for a video in the article and for the same video
// popped out into a window of its own. Run by `article_video.rs` in
// Viaduct's own script world; the page itself still has no script.
//
// A video stands in the page as `<span class="viaduct-video">`, its picture
// linked to it. The player goes in a shadow root on that span and leaves
// the span as it was, so drawing the same article again (its feed's icon
// arrived, another text size) finds nothing changed there and the video
// plays on (`article_update.js`).
//
// The controls are laid out as Safari's are, which NetNewsWire on the Mac
// shows: full screen (and the pop-out button) at the top left, volume at
// the top right, the rest in one bar along the bottom.
(command) => {
    globalThis.viaductVideo ??= (() => {
        const post = (message) =>
            webkit.messageHandlers.viaductVideo.postMessage(JSON.stringify(message));

        const svg = (shapes) => `<svg viewBox="0 0 24 24" aria-hidden="true">${shapes}</svg>`;
        const line = (d) => `<path class="line" d="${d}"/>`;
        const skip = (turn) =>
            svg(
                `<g ${turn}>${line("M12 5a8.2 8.2 0 1 1-5.8 2.4")}<path d="M12.8 1.9 8.6 5l4.2 3.1z"/></g>` +
                    '<text x="12" y="16.1" text-anchor="middle">15</text>',
            );
        const speaker = '<path d="M3 9.4v5.2c0 .5.4.9.9.9h3l4.2 3.7c.6.5 1.4.1 1.4-.7v-13c0-.8-.8-1.2-1.4-.7L6.9 8.5h-3c-.5 0-.9.4-.9.9z"/>';
        const frame = line("M4.5 5h15A1.5 1.5 0 0 1 21 6.5v11a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5v-11A1.5 1.5 0 0 1 4.5 5z");
        const ICONS = {
            play: svg('<path d="M7 4.6v14.8c0 1 1 1.5 1.8 1l11.5-7.4c.8-.5.8-1.6 0-2.1L8.8 3.6C8 3.1 7 3.7 7 4.6z"/>'),
            pause: svg('<rect x="5.5" y="4" width="4.6" height="16" rx="1.2"/><rect x="13.9" y="4" width="4.6" height="16" rx="1.2"/>'),
            back: skip(""),
            forward: skip('transform="matrix(-1 0 0 1 24 0)"'),
            fullscreen: svg(line("M4.5 10.5v-6h6M4.5 4.5l6 6M19.5 13.5v6h-6M19.5 19.5l-6-6")),
            window: svg(line("M10.5 4.5v6h-6M10.5 10.5l-6-6M13.5 19.5v-6h6M13.5 13.5l6 6")),
            popOut: svg(`${frame}<rect x="11.5" y="11.5" width="7" height="5" rx="1"/>${line("M6 8l3 3M9.2 8.2V11.2H6.2")}`),
            popIn: svg(`${frame}<rect x="11.5" y="11.5" width="7" height="5" rx="1"/>${line("M9.2 11.2l-3-3M6 11V8h3")}`),
            volume: svg(`${speaker}${line("M15.2 9.2a4 4 0 0 1 0 5.6M17.7 6.8a7.4 7.4 0 0 1 0 10.4M20.1 4.5a10.6 10.6 0 0 1 0 15")}`),
            muted: svg(`${speaker}${line("M15.5 9.5l5 5M20.5 9.5l-5 5")}`),
            more: svg(line("M5 5l7 7-7 7M12.5 5l7 7-7 7")),
        };

        const STYLE = `
            :host {
                width: 100% !important;
                aspect-ratio: auto !important;
                overflow: visible !important;
                background: none !important;
            }
            .player, .player * { box-sizing: border-box; }
            .player {
                container-type: inline-size;
                position: relative;
                width: min(100%, calc(80vh * var(--ratio)));
                aspect-ratio: var(--ratio);
                overflow: hidden;
                background: #000;
                color: #fff;
                font: 500 13px/1 "Inter", system-ui, sans-serif;
                font-variant-numeric: tabular-nums;
                outline: none;
                user-select: none;
                -webkit-user-select: none;
            }
            :host(:fullscreen) .player, .player.fill {
                width: 100vw;
                height: 100vh;
                aspect-ratio: auto;
            }
            .player.idle { cursor: none; }
            video, iframe {
                display: block;
                width: 100%;
                height: 100%;
                margin: 0;
                border: 0;
                object-fit: contain;
            }
            .bar {
                position: absolute;
                display: flex;
                align-items: center;
                height: 46px;
                padding: 0 11px;
                gap: 2px;
                border-radius: 23px;
                background: rgba(52, 52, 52, 0.5);
                -webkit-backdrop-filter: blur(18px) saturate(1.7);
                backdrop-filter: blur(18px) saturate(1.7);
                box-shadow: inset 0 0 0 0.5px rgba(255, 255, 255, 0.1);
                transition: opacity 200ms ease-out;
            }
            .idle .bar, .idle .menu { opacity: 0; pointer-events: none; }
            .window { top: 6px; left: 6px; padding: 0 6px; }
            .sound { top: 6px; right: 6px; }
            .transport { left: 6px; right: 6px; bottom: 6px; padding: 0 14px; }
            button {
                flex: none;
                display: grid;
                place-items: center;
                width: 34px;
                height: 34px;
                margin: 0;
                padding: 0;
                border: 0;
                border-radius: 17px;
                background: none;
                color: inherit;
                font: inherit;
            }
            button:hover { background: rgba(255, 255, 255, 0.12); }
            button:active { background: rgba(255, 255, 255, 0.22); }
            :is(button, input):focus-visible { outline: 2px solid rgba(255, 255, 255, 0.85); }
            .transport button { width: 28px; border-radius: 10px; }
            svg { width: 19px; height: 19px; fill: currentColor; display: block; }
            .skip svg { width: 22px; height: 22px; }
            .line { fill: none; stroke: currentColor; stroke-width: 1.7; stroke-linecap: round; stroke-linejoin: round; }
            text { font: 700 8px "Inter", system-ui, sans-serif; }
            input {
                -webkit-appearance: none;
                appearance: none;
                height: 24px;
                margin: 0;
                background: none;
                --knob: 21px;
            }
            input::-webkit-slider-runnable-track {
                height: 7px;
                border-radius: 4px;
                background: linear-gradient(#fff, #fff) 0 0 / calc(var(--knob) / 2 + (100% - var(--knob)) * var(--at, 0)) 100% no-repeat
                    rgba(255, 255, 255, 0.18);
            }
            input::-webkit-slider-thumb {
                -webkit-appearance: none;
                width: var(--knob);
                height: 17px;
                margin-top: -5px;
                border-radius: 9px;
                background: #fff;
                box-shadow: 0 1px 4px rgba(0, 0, 0, 0.35);
            }
            .seek { flex: 1; min-width: 40px; margin: 0 4px; }
            .volume { width: 134px; margin-left: 4px; }
            .time { flex: none; min-width: 38px; text-align: center; }
            .menu {
                position: absolute;
                right: 6px;
                bottom: 58px;
                display: flex;
                flex-direction: column;
                padding: 6px;
                border-radius: 16px;
                background: rgba(52, 52, 52, 0.6);
                -webkit-backdrop-filter: blur(24px) saturate(1.7);
                backdrop-filter: blur(24px) saturate(1.7);
                box-shadow: inset 0 0 0 0.5px rgba(255, 255, 255, 0.12);
                transition: opacity 200ms ease-out;
            }
            .menu span { padding: 6px 12px 5px; opacity: 0.6; font-size: 11px; }
            .menu button { display: flex; justify-content: space-between; width: 100%; height: 26px; padding: 0 12px; border-radius: 10px; }
            .menu button[aria-checked="true"]::after { content: "✓"; }
            [hidden] { display: none !important; }
            .note {
                position: absolute;
                inset: 0;
                display: flex;
                flex-direction: column;
                align-items: center;
                justify-content: center;
                gap: 14px;
                padding: 16px;
                background: #000;
                text-align: center;
                line-height: 1.4;
            }
            .note svg { width: 40px; height: 40px; opacity: 0.6; }
            .note button { width: auto; padding: 0 16px; background: rgba(255, 255, 255, 0.16); }
            .note button:hover { background: rgba(255, 255, 255, 0.26); }
            .wait {
                position: absolute;
                inset: 0;
                width: 34px;
                height: 34px;
                margin: auto;
                border-radius: 50%;
                border: 3px solid rgba(255, 255, 255, 0.25);
                border-top-color: #fff;
                pointer-events: none;
                animation: wait 0.9s linear infinite;
            }
            @keyframes wait { to { transform: rotate(1turn); } }
            .under {
                display: flex;
                justify-content: flex-end;
                width: min(100%, calc(80vh * var(--ratio)));
                padding-top: 6px;
                font: 500 13px/1 "Inter", system-ui, sans-serif;
            }
            .under button { display: flex; gap: 6px; width: auto; height: 28px; padding: 0 10px; opacity: 0.75; }
            .under button:hover { background: color-mix(in srgb, currentColor 12%, transparent); opacity: 1; }
            :host(:fullscreen) .under { display: none; }
            @container (max-width: 440px) {
                .volume, .transport .skip { display: none; }
                .sound { padding: 0 6px; }
            }
            @container (max-width: 260px) { .time, .transport .more { display: none; } }
        `;

        const clock = (seconds) => {
            const whole = Math.max(0, Math.floor(Number.isFinite(seconds) ? seconds : 0));
            const two = (n) => String(n).padStart(2, "0");
            const minutes = `${two(Math.floor(whole / 60) % 60)}:${two(whole % 60)}`;
            return whole < 3600 ? minutes : `${Math.floor(whole / 3600)}:${minutes}`;
        };

        // The players on this page, by the span each stands in, and where a
        // video that isn't playing goes on from.
        const players = new Map();
        const resumeAt = new WeakMap();
        // The volume and speed chosen last, for the next video.
        const sound = { volume: 1, muted: false };

        const link = (host) => host.querySelector("a");
        const ratioOf = (host) => {
            const { width, height } = host.getBoundingClientRect();
            return width > 0 && height > 0 ? width / height : 16 / 9;
        };

        class Player {
            constructor(host, options) {
                this.host = host;
                this.options = options;
                this.href = link(host).href;
                this.ratio = ratioOf(host);
                this.gone = new AbortController();
                this.root = host.shadowRoot ?? host.attachShadow({ mode: "open" });
                this.root.innerHTML = `<style>${STYLE}</style><div class="player" tabindex="-1"></div>`;
                this.box = this.root.querySelector(".player");
                this.box.classList.toggle("fill", Boolean(options.popped));
                this.setRatio(this.ratio);
                players.set(host, this);
            }

            on(target, types, run) {
                for (const type of types.split(" ")) {
                    target.addEventListener(type, run, { signal: this.gone.signal });
                }
            }

            setRatio(ratio) {
                this.ratio = ratio;
                this.root.host.shadowRoot.querySelector(".player").style.setProperty("--ratio", ratio);
                this.root.querySelector(".under")?.style.setProperty("--ratio", ratio);
            }

            button(className, icon, label, run) {
                const button = document.createElement("button");
                button.type = "button";
                button.className = className;
                this.paint(button, icon, label);
                this.on(button, "click", run);
                return button;
            }

            paint(button, icon, label) {
                button.innerHTML = ICONS[icon] ?? "";
                button.title = label;
                button.setAttribute("aria-label", label);
            }

            // The button that takes the video out of the article, or back.
            popButton() {
                if (!this.options.popped) {
                    return this.button("pop", "popOut", "Pop Out", () => this.popOut());
                }
                return this.options.home
                    ? this.button("pop", "popIn", "Return to Article", () => post({ type: "popIn" }))
                    : null;
            }

            popOut() {
                const state = this.state();
                if (document.fullscreenElement) {
                    document.exitFullscreen();
                }
                post({
                    type: "popOut",
                    href: this.href,
                    embed: "player" in this.host.dataset,
                    ratio: this.ratio,
                    loop: "loop" in this.host.dataset,
                    ...state,
                });
                this.away();
            }

            // The article's side of a video that plays in its own window.
            away() {
                this.quiet();
                const note = document.createElement("div");
                note.className = "note";
                note.innerHTML = `${ICONS.popOut}<div>This video is playing in its own window.</div>`;
                const back = this.button("", "", "Play Here", () => post({ type: "popIn" }));
                back.textContent = "Play Here";
                note.append(back);
                this.box.replaceChildren(note);
                this.box.classList.remove("idle");
                this.root.querySelector(".under")?.remove();
                this.isAway = true;
            }

            // Stop, and let go of the stream.
            quiet() {
                this.gone.abort();
                this.gone = new AbortController();
                clearTimeout(this.resting);
            }

            // Take the player away; the picture shows again.
            remove() {
                this.quiet();
                this.root.innerHTML = "<slot></slot>";
                players.delete(this.host);
            }

            toggleFullscreen() {
                if (document.fullscreenElement) {
                    document.exitFullscreen();
                } else {
                    this.host.requestFullscreen().catch(() => {});
                }
            }
        }

        // A video file, in WebKit's own <video> with Viaduct's controls.
        class FilePlayer extends Player {
            constructor(host, options) {
                super(host, options);
                const video = (this.video = document.createElement("video"));
                video.playsInline = true;
                video.loop = "loop" in host.dataset;
                const picture = host.querySelector("img");
                if (picture) {
                    video.poster = picture.src;
                }
                const state = { ...sound, rate: 1, time: 0, paused: false, ...options.state };
                video.volume = state.volume;
                video.muted = state.muted;
                video.defaultPlaybackRate = video.playbackRate = state.rate;
                if (state.time > 0) {
                    this.on(video, "loadedmetadata", () => {
                        if (!this.sought) {
                            this.sought = true;
                            video.currentTime = state.time;
                        }
                    });
                }
                this.build();
                video.src = this.href;
                if (state.paused) {
                    video.preload = "auto";
                } else {
                    this.play();
                }
            }

            build() {
                const { video, box } = this;
                const bar = (name, ...parts) => {
                    const element = document.createElement("div");
                    element.className = `bar ${name}`;
                    element.append(...parts.filter(Boolean));
                    return element;
                };
                const slider = (name, label, max, step, run) => {
                    const input = document.createElement("input");
                    input.type = "range";
                    input.className = name;
                    input.max = max;
                    input.step = step;
                    input.setAttribute("aria-label", label);
                    this.on(input, "input", run);
                    return input;
                };
                const slide = (input, value) => {
                    input.value = value;
                    input.style.setProperty("--at", input.max > 0 ? input.value / input.max : 0);
                };
                const time = () => {
                    const label = document.createElement("div");
                    label.className = "time";
                    label.textContent = clock(0);
                    return label;
                };

                const full = this.button("", "fullscreen", "Enter Full Screen", () => this.toggleFullscreen());
                const play = this.button("", "play", "Play", () => this.toggle());
                const back = this.button("skip", "back", "Skip Back 15 Seconds", () => this.skip(-15));
                const forward = this.button("skip", "forward", "Skip Forward 15 Seconds", () => this.skip(15));
                const mute = this.button("", "volume", "Mute", () => {
                    video.muted = !video.muted;
                    if (!video.muted && video.volume === 0) {
                        video.volume = 0.5;
                    }
                });
                const volume = slider("volume", "Volume", 1, 0.01, () => {
                    video.volume = volume.valueAsNumber;
                    video.muted = video.volume === 0;
                });
                const seek = slider("seek", "Position", 0, "any", () => {
                    video.currentTime = seek.valueAsNumber;
                    slide(seek, seek.value);
                });
                const elapsed = time();
                const length = time();
                const more = this.button("more", "more", "Playback Speed", () => {
                    menu.hidden = !menu.hidden;
                });
                const menu = document.createElement("div");
                menu.className = "menu";
                menu.hidden = true;
                menu.setAttribute("role", "menu");
                menu.innerHTML = "<span>Playback Speed</span>";
                const speeds = [0.5, 1, 1.25, 1.5, 2].map((rate) => {
                    const speed = this.button("", "", `${rate}×`, () => {
                        video.defaultPlaybackRate = video.playbackRate = rate;
                        menu.hidden = true;
                    });
                    speed.textContent = `${rate}×`;
                    speed.setAttribute("role", "menuitemradio");
                    menu.append(speed);
                    return [rate, speed];
                });
                const wait = document.createElement("div");
                wait.className = "wait";
                wait.hidden = true;

                box.append(
                    video,
                    wait,
                    bar("window", full, this.popButton()),
                    bar("sound", volume, mute),
                    bar("transport", back, play, forward, elapsed, seek, length, more),
                    menu,
                );

                const showTime = () => {
                    const { currentTime, duration } = video;
                    seek.max = Number.isFinite(duration) ? duration : 0;
                    slide(seek, currentTime);
                    seek.setAttribute("aria-valuetext", clock(currentTime));
                    elapsed.textContent = clock(currentTime);
                    length.textContent = Number.isFinite(duration) ? clock(duration) : "--:--";
                };
                const showSound = () => {
                    const silent = video.muted || video.volume === 0;
                    slide(volume, video.muted ? 0 : video.volume);
                    this.paint(mute, silent ? "muted" : "volume", silent ? "Unmute" : "Mute");
                    sound.volume = video.volume;
                    sound.muted = video.muted;
                };
                const showSpeed = () => {
                    for (const [rate, speed] of speeds) {
                        speed.setAttribute("aria-checked", String(rate === video.playbackRate));
                    }
                };
                showSound();
                showSpeed();

                this.on(video, "timeupdate durationchange seeking seeked", showTime);
                this.on(video, "volumechange", showSound);
                this.on(video, "ratechange", showSpeed);
                this.on(video, "loadedmetadata", () => {
                    if (video.videoWidth && video.videoHeight) {
                        this.setRatio(video.videoWidth / video.videoHeight);
                    }
                });
                this.on(video, "play pause ended", () => {
                    this.paint(play, video.paused ? "play" : "pause", video.paused ? "Play" : "Pause");
                    this.stir();
                });
                this.on(video, "play", () => {
                    // One video sounds at a time.
                    for (const other of players.values()) {
                        if (other !== this) {
                            other.video?.pause();
                        }
                    }
                });
                this.on(video, "waiting seeking", () => (wait.hidden = false));
                this.on(video, "playing seeked canplay pause error", () => (wait.hidden = true));
                this.on(video, "error", () => this.failed());
                if (this.options.popped) {
                    this.on(video, "timeupdate pause play ended volumechange ratechange", () =>
                        post({ type: "state", ...this.state() }),
                    );
                }

                this.on(video, "click", () => {
                    if (menu.hidden) {
                        this.toggle();
                    }
                    menu.hidden = true;
                });
                this.on(video, "dblclick", () => this.toggleFullscreen());
                this.on(box, "pointermove pointerdown focusin keydown", () => this.stir());
                this.on(box, "pointerleave", () => this.rest(400));
                this.on(box, "keydown", (event) => {
                    // Space plays and pauses; on a button it presses that.
                    if (event.key === " " && !event.composedPath()[0].closest?.("button")) {
                        event.preventDefault();
                        this.toggle();
                    }
                });
                this.on(document, "fullscreenchange", () => {
                    const on = document.fullscreenElement === this.host;
                    this.paint(full, on ? "window" : "fullscreen", on ? "Exit Full Screen" : "Enter Full Screen");
                });
            }

            state() {
                const { currentTime, ended, paused, volume, muted, playbackRate } = this.video;
                return {
                    time: ended ? 0 : currentTime,
                    paused: ended || paused,
                    volume,
                    muted,
                    rate: playbackRate,
                };
            }

            play() {
                this.video.play().catch(() => {});
            }

            toggle() {
                if (this.video.paused) {
                    this.play();
                } else {
                    this.video.pause();
                }
            }

            skip(seconds) {
                const { video } = this;
                const end = Number.isFinite(video.duration) ? video.duration : Infinity;
                video.currentTime = Math.min(end, Math.max(0, video.currentTime + seconds));
            }

            // Show the controls, and hide them once the pointer rests.
            stir() {
                this.box.classList.remove("idle");
                this.rest(2500);
            }

            rest(after) {
                clearTimeout(this.resting);
                this.resting = setTimeout(() => {
                    if (!this.video.paused && this.root.querySelector(".menu")?.hidden) {
                        this.box.classList.add("idle");
                    }
                }, after);
            }

            failed() {
                const note = document.createElement("div");
                note.className = "note";
                note.innerHTML = "<div>This video couldn’t be played here.</div>";
                const open = this.button("", "", "Open in Browser", () => post({ type: "open", href: this.href }));
                open.textContent = "Open in Browser";
                note.append(open);
                this.box.replaceChildren(note);
                this.box.classList.remove("idle");
            }

            quiet() {
                super.quiet();
                this.video.pause();
                this.video.removeAttribute("src");
                this.video.load();
            }
        }

        // A YouTube or Vimeo video, in its own player. That one brings its
        // own controls, so the pop-out button goes under it.
        class EmbedPlayer extends Player {
            constructor(host, options) {
                super(host, options);
                const state = { time: resumeAt.get(host) ?? Number(host.dataset.start ?? 0), ...options.state };
                this.now = { time: state.time, paused: false };
                const start = Math.floor(state.time);
                const src = new URL(host.dataset.player);
                this.vimeo = src.host === "player.vimeo.com";
                if (this.vimeo) {
                    src.hash = start > 0 ? `t=${start}s` : "";
                } else {
                    src.searchParams.set("enablejsapi", "1");
                    src.searchParams.set("origin", location.origin);
                    if (start > 0) {
                        src.searchParams.set("start", start);
                    }
                }
                const iframe = (this.iframe = document.createElement("iframe"));
                iframe.allow = "autoplay; fullscreen; encrypted-media; picture-in-picture";
                iframe.allowFullscreen = true;
                // YouTube refuses to play for a page that doesn't say where
                // it is; the page's own policy sends nothing.
                iframe.referrerPolicy = "strict-origin-when-cross-origin";
                iframe.title = "Video";
                this.on(window, "message", (event) => {
                    if (event.source === iframe.contentWindow) {
                        this.heard(event.data);
                    }
                });
                this.on(iframe, "load", () => this.listen());
                iframe.src = src.href;
                this.box.append(iframe);
                const pop = this.popButton();
                if (pop && !options.popped) {
                    const under = document.createElement("div");
                    under.className = "under";
                    pop.append("Pop Out");
                    under.append(pop);
                    this.box.after(under);
                    this.setRatio(this.ratio);
                }
            }

            // Ask the player to report where it is: YouTube's and Vimeo's
            // own message interfaces for the page around them.
            listen() {
                this.tell(
                    this.vimeo
                        ? { method: "addEventListener", value: "timeupdate" }
                        : { event: "listening", id: 1, channel: "widget" },
                );
            }

            tell(message) {
                this.iframe.contentWindow?.postMessage(JSON.stringify(message), "*");
            }

            heard(data) {
                let message;
                try {
                    message = typeof data === "string" ? JSON.parse(data) : data;
                } catch {
                    return;
                }
                if (this.vimeo && message?.event === "ready") {
                    this.listen();
                }
                const time = this.vimeo ? message?.data?.seconds : message?.info?.currentTime;
                if (typeof time === "number" && time > 0) {
                    this.now.time = time;
                    if (this.options.popped) {
                        post({ type: "state", ...this.state() });
                    }
                }
            }

            state() {
                return { ...this.now };
            }

            play() {}

            quiet() {
                super.quiet();
                this.iframe.remove();
            }
        }

        const start = (host, options) => {
            players.get(host)?.remove();
            return "player" in host.dataset ? new EmbedPlayer(host, options) : new FilePlayer(host, options);
        };
        const find = (href) => {
            const address = URL.parse(href)?.href;
            return [...document.querySelectorAll(".viaduct-video")].find(
                (host) => link(host)?.href === address,
            );
        };

        return {
            // Play the video linked to `href` where it stands. "none" when
            // the page doesn't show it.
            play({ href, options = {}, reveal }) {
                const host = find(href);
                if (!host) {
                    return "none";
                }
                const player = players.get(host);
                if (player && !player.isAway) {
                    player.play();
                } else {
                    start(host, options);
                }
                if (reveal) {
                    host.scrollIntoView({ block: "center", behavior: "smooth" });
                }
                return "playing";
            },
            // The video's own window closed: go on here from where it got
            // to, or wait there.
            popIn({ href, state }) {
                const host = find(href);
                const player = host && players.get(host);
                if (!player?.isAway) {
                    return "none";
                }
                if (state.paused && "player" in host.dataset) {
                    resumeAt.set(host, state.time);
                    player.remove();
                } else {
                    start(host, { state });
                }
                return "playing";
            },
            stop() {
                for (const player of [...players.values()]) {
                    player.remove();
                }
                return "stopped";
            },
        };
    })();
    return globalThis.viaductVideo[command.name](command);
}
