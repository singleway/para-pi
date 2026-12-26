// Run on macOS with an AppKit session. This exercises the production WebKit bridge.
#import "panel_mac.m"

static int calls;
static BOOL expectTimeout;
static NSTimeInterval started;

// Intercept native edit actions in the test only. Never read or overwrite the user's pasteboard.
@interface EditProbe : WorkPanelPage
@property(nonatomic) SEL received;
@end
@implementation EditProbe
- (void)copy:(id)sender { self.received = _cmd; }
- (void)cut:(id)sender { self.received = _cmd; }
- (void)paste:(id)sender { self.received = _cmd; }
- (void)pasteAsPlainText:(id)sender { self.received = _cmd; }
- (void)selectAll:(id)sender { self.received = _cmd; }
@end

static NSEvent *commandKey(NSWindow *window, NSString *key, NSEventModifierFlags extra) {
    return [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
        modifierFlags:NSEventModifierFlagCommand | extra timestamp:0 windowNumber:window.windowNumber
        context:nil characters:key charactersIgnoringModifiers:key isARepeat:NO keyCode:0];
}

static void checkEditKeys(WorkInspectorPanel *panel) {
    NSWindow *window = panel.window;
    EditProbe *probe = [[EditProbe alloc] initWithFrame:panel.bounds configuration:[WKWebViewConfiguration new]];
    [panel addSubview:probe];
    if (![window makeFirstResponder:probe]) exit(6);
    NSEvent *paste = commandKey(window, @"v", 0);
    if ([panel.page handleEditKey:commandKey(window, @"a", 0)] || [probe handleEditKey:paste]) exit(7);
    probe.editingEnabled = YES;
    NSDictionary *actions = @{@"a": @"selectAll:", @"c": @"copy:", @"x": @"cut:", @"v": @"paste:", @"V": @"pasteAsPlainText:"};
    for (NSString *key in actions) {
        probe.received = NULL;
        NSEventModifierFlags extra = [key isEqual:@"V"] ? NSEventModifierFlagShift : 0;
        if (![probe handleEditKey:commandKey(window, key, extra)] ||
            probe.received != NSSelectorFromString(actions[key])) exit(8);
    }
    NSEventModifierFlags matchStyle = NSEventModifierFlagShift | NSEventModifierFlagOption;
    if (![probe handleEditKey:commandKey(window, @"V", matchStyle)] || probe.received != @selector(pasteAsPlainText:)) exit(8);
    if ([probe handleEditKey:commandKey(window, @"q", 0)] ||
        [probe handleEditKey:commandKey(window, @"v", NSEventModifierFlagOption)] ||
        [probe handleEditKey:commandKey(window, @"c", NSEventModifierFlagShift)] ||
        [probe handleEditKey:commandKey(window, @"v", NSEventModifierFlagControl)]) exit(9);
    if (probe.undoManager == panel.page.undoManager) exit(10);
    probe.hidden = YES;
    if ([probe handleEditKey:paste]) exit(12);
    [probe removeFromSuperview];
    if (![window makeFirstResponder:panel.page] || !panel.editKeyMonitor) exit(13);
    // A sandboxed frame needs a real WebKit click to focus the textarea.
    NSPoint point = [panel.page convertPoint:NSMakePoint(26, 20) toView:nil];
    for (NSUInteger type = NSEventTypeLeftMouseDown; type <= NSEventTypeLeftMouseUp; ++type) {
        NSEvent *click = [NSEvent mouseEventWithType:type location:point modifierFlags:0
            timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:window.windowNumber
            context:nil eventNumber:1 clickCount:1 pressure:1];
        if (type == NSEventTypeLeftMouseDown) [panel.page mouseDown:click];
        else [panel.page mouseUp:click];
    }
}

static void onCall(const void *context, const uint8_t *bytes, size_t length) {
    if (!bytes) {
        if (expectTimeout && NSProcessInfo.processInfo.systemUptime - started >= 7.5) {
            WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)context;
            dispatch_async(dispatch_get_main_queue(), ^{
                if (panel.page || panel.callback) exit(5);
                work_panel_destroy((void *)context);
                if (panel.superview) exit(5);
                NSLog(@"Inspector handshake timed out and revoked its WebView");
                exit(0);
            });
            return;
        }
        NSLog(@"The inspector failed to load");
        exit(1);
    }
    if (expectTimeout) exit(2);
    NSString *request = [[NSString alloc] initWithBytes:bytes length:length encoding:NSUTF8StringEncoding];
    if (++calls == 1 && [request isEqualToString:@"{\"id\":\"1\",\"action\":\"ping\",\"arguments\":{}}"]) {
        const char *dark = "{\"id\":\"codex\",\"mode\":\"dark\",\"values\":{\"--bg\":\"#171717ff\"}}";
        work_panel_theme((void *)context, (const uint8_t *)dark, strlen(dark));
        const char *state = "{\"type\":\"hostState\",\"field\":\"session\",\"value\":{\"id\":\"fixture\"}}";
        work_panel_event((void *)context, (const uint8_t *)state, strlen(state));
        const char *response = "{\"id\":\"1\",\"value\":{\"ok\":true}}";
        work_panel_reply((void *)context, (const uint8_t *)response, strlen(response));
        return;
    }
    if (calls == 2 && [request isEqualToString:@"{\"id\":\"2\",\"action\":\"confirmed\",\"arguments\":{}}"]) {
        checkEditKeys((__bridge WorkInspectorPanel *)context);
        return;
    }
    if (calls == 3 && [request isEqualToString:@"{\"id\":\"3\",\"action\":\"clicked\",\"arguments\":{}}"]) {
        WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)context;
        [NSApp sendEvent:commandKey(panel.window, @"a", 0)];
        return;
    }
    if (calls == 4 && [request isEqualToString:@"{\"id\":\"4\",\"action\":\"selected\",\"arguments\":{}}"]) {
        WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)context;
        [(id<NSTextInputClient>)panel.page insertText:@"changed" replacementRange:NSMakeRange(NSNotFound, 0)];
        return;
    }
    if (calls >= 5 && calls <= 7) {
        WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)context;
        NSDictionary *edit = [NSJSONSerialization JSONObjectWithData:[request dataUsingEncoding:NSUTF8StringEncoding]
            options:0 error:nil];
        NSString *expected = calls == 6 ? @"Inspector bridge test" : @"changed";
        if (![edit[@"action"] isEqual:@"edit"] || ![edit[@"arguments"][@"value"] isEqual:expected]) exit(11);
        if (calls < 7) {
            [NSApp sendEvent:commandKey(panel.window, @"z", calls == 5 ? 0 : NSEventModifierFlagShift)];
            return;
        }
        if (!panel.superview) exit(5);
        WorkPanelPage *page = panel.page;
        work_panel_destroy((void *)context);
        if (panel.superview || panel.editKeyMonitor || page.editingEnabled) exit(5);
        NSLog(@"Inspector sandbox, editing shortcuts, theme, host events, RPC and teardown passed");
        exit(0);
    }
    NSLog(@"Unexpected inspector request %@", request);
    exit(2);
}

int main(int argc, const char *argv[]) {
    expectTimeout = argc == 3 && strcmp(argv[2], "--no-handshake") == 0;
    if (argc != 2 && !expectTimeout) return 3;
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(100, 100, 640, 480)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = @"Inspector bridge regression";
        NSData *bridge = [NSData dataWithContentsOfFile:@(argv[1])];
        NSString *html = @"<textarea style='position:fixed;inset:0;width:100%;height:100%'>Inspector bridge test</textarea><script>"
            "let isolated = false;"
            "try { void parent.document; } catch { isolated = true; }"
            "addEventListener('message', e => {"
            "  if (e.source !== parent || e.data.type !== 'rpi-component-init') return;"
            "  const port = e.ports[0];"
            "  let light = false, dark = false, state = false, replied = false;"
            "  port.onmessage = ({ data }) => {"
            "    if (data.type === 'theme' && data.id === 'codex') {"
            "      if (!light && data.mode === 'light' && data.values['--bg'] === '#ffffffff') {"
            "        light = true;"
            "        port.postMessage({ type: 'call', id: 'start', action: 'ping', arguments: {} });"
            "      }"
            "      if (data.mode === 'dark' && data.values['--bg'] === '#171717ff') dark = true;"
            "    }"
            "    if (data.type === 'hostState' && data.field === 'session' && data.value.id === 'fixture') state = true;"
            "    if (data.value?.ok) replied = true;"
            "    if (light && dark && state && replied && isolated && typeof RTCPeerConnection === 'undefined') {"
            "      if (typeof navigator.clipboard !== 'undefined') return;"
            "      const input = document.querySelector('textarea');"
            "      input.onclick = () => port.postMessage({type:'call',id:'click',action:'clicked',arguments:{}});"
            "      let edits = 0;"
            "      input.oninput = () => port.postMessage({type:'call', id:'edit'+(++edits),"
            "        action:'edit', arguments:{value:input.value}});"
            "      input.onselect = () => {"
            "        if (input.selectionStart || input.selectionEnd !== input.value.length) return;"
            "        input.onselect = null;"
            "        port.postMessage({type:'call',id:'selection',action:'selected',arguments:{}});"
            "      };"
            "      port.postMessage({ type: 'call', id: 'confirm', action: 'confirmed', arguments: {} });"
            "    }"
            "  };"
            "  port.postMessage({ type: 'call', id: 'bad id', action: 'ignored', arguments: {} });"
            "  port.postMessage({ type: 'call', id: 'large', action: 'ignored', arguments: '草'.repeat(6000) });"
            "});"
            "parent.postMessage({ type: 'rpi-component-ready', protocol: 1 }, '*');</script>";
        if (expectTimeout) html = @"<p>Component without a handshake</p>";
        NSData *document = [html dataUsingEncoding:NSUTF8StringEncoding];
        void *host = (__bridge void *)window.contentView;
        started = NSProcessInfo.processInfo.systemUptime;
        void *panel = work_panel_create(host, document.bytes, document.length, bridge.bytes, bridge.length, NULL, onCall);
        if (!panel) return 3;
        ((__bridge WorkInspectorPanel *)panel).context = panel;
        const char *light = "{\"id\":\"codex\",\"mode\":\"light\",\"values\":{\"--bg\":\"#ffffffff\"}}";
        work_panel_theme(panel, (const uint8_t *)light, strlen(light));
        work_panel_mount(panel, host, 0, 0, 640, 480);
        [window makeKeyAndOrderFront:nil];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
            NSLog(@"Inspector handshake or round trip timed out");
            exit(4);
        });
        [app run];
    }
}
