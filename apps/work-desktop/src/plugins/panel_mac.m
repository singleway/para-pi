#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <math.h>

// Keep in sync with the Rust and JavaScript limits. Native rejects oversized IPC
// before handing any bytes to Rust; Rust owns protocol and pending-call validation.
static const NSUInteger maxMessageBytes = 16 * 1024 + 512;
static NSString *const handlerName = @"workInspectorPanel";
static NSString *const outerDocument =
    @"<!doctype html><meta charset='utf-8'><meta name='referrer' content='no-referrer'>"
    "<style>html,body{margin:0;width:100%;height:100%;overflow:hidden}"
    "iframe{display:block;border:0;width:100%;height:100%}</style><body></body>";

typedef void (*WorkPanelCall)(const void *, const uint8_t *, size_t);

// The shared rule list contains only app-provided constants. Every panel uses its
// own nonpersistent store and controller and waits for the blocker before loading.
static void withPanelRules(void (^completion)(WKContentRuleList *)) {
    static dispatch_once_t once;
    static dispatch_group_t compiling;
    static WKContentRuleList *rules;
    dispatch_once(&once, ^{
        compiling = dispatch_group_create();
        dispatch_group_enter(compiling);
        NSString *source = @"["
            "{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}},"
            "{\"trigger\":{\"url-filter\":\"^about:blank$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
            "{\"trigger\":{\"url-filter\":\"^about:srcdoc$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
            "{\"trigger\":{\"url-filter\":\"^data:\",\"resource-type\":[\"image\"]},\"action\":{\"type\":\"ignore-previous-rules\"}}"
            "]";
        [WKContentRuleListStore.defaultStore compileContentRuleListForIdentifier:@"work-inspector-panel-v1"
            encodedContentRuleList:source completionHandler:^(WKContentRuleList *list, NSError *error) {
                rules = list;
                if (!list) NSLog(@"Unable to compile inspector panel content rules: %@", error);
                dispatch_group_leave(compiling);
            }];
    });
    dispatch_group_notify(compiling, dispatch_get_main_queue(), ^{ completion(rules); });
}

@interface WorkPanelPage : WKWebView
@property(nonatomic) BOOL editingEnabled;
@property(nonatomic, strong) NSMenu *editMenu;
@property(nonatomic, strong) NSUndoManager *editHistory;
- (BOOL)handleEditKey:(NSEvent *)event;
@end

@implementation WorkPanelPage
// WebKit registers undo operations with its responder. Keep histories private
// even when two plugin panels share a window with the workbench editor.
- (NSUndoManager *)undoManager {
    if (!_editHistory) _editHistory = [NSUndoManager new];
    return _editHistory;
}

- (BOOL)ownsEditorInWindow:(NSWindow *)window {
    if (!self.editingEnabled || !window || window != self.window || self.hiddenOrHasHiddenAncestor) return NO;
    NSResponder *target = window.firstResponder;
    return target == self || ([target isKindOfClass:NSView.class] && [(NSView *)target isDescendantOf:self]);
}

- (BOOL)handleEditKey:(NSEvent *)event {
    NSEventModifierFlags flags = event.modifierFlags & (NSEventModifierFlagCommand |
        NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl);
    if (!(flags & NSEventModifierFlagCommand) || (flags & NSEventModifierFlagControl) ||
        ![self ownsEditorInWindow:event.window]) return NO;
    NSString *key = event.charactersIgnoringModifiers.lowercaseString;
    BOOL shift = (flags & NSEventModifierFlagShift) != 0;
    // Support both browser and AppKit bindings for Paste and Match Style.
    if ((flags & NSEventModifierFlagOption) && !(shift && [key isEqualToString:@"v"])) return NO;
    if ([key isEqualToString:@"z"]) {
        if (shift) [self.undoManager redo];
        else [self.undoManager undo];
        return YES;
    }
    SEL action = NULL;
    if ([key isEqualToString:@"v"]) action = shift ? @selector(pasteAsPlainText:) : @selector(paste:);
    else if (!shift && [key isEqualToString:@"a"]) action = @selector(selectAll:);
    else if (!shift && [key isEqualToString:@"c"]) action = @selector(copy:);
    else if (!shift && [key isEqualToString:@"x"]) action = @selector(cut:);
    // Never search the window responder chain or expose pasteboard data to IPC.
    return action && [NSApp sendAction:action to:self from:nil];
}

- (void)rightMouseDown:(NSEvent *)event {
    if (!self.editingEnabled || self.hiddenOrHasHiddenAncestor || event.window != self.window) return;
    if (![self ownsEditorInWindow:event.window]) [self.window makeFirstResponder:self];
    if (![self ownsEditorInWindow:event.window]) return;
    // Use AppKit's localized editing commands without WebKit navigation or services.
    NSMenu *menu = [NSMenu new];
    for (NSMenuItem *item in NSTextView.defaultMenu.itemArray) {
        SEL action = item.action;
        if (action != @selector(cut:) && action != @selector(copy:) &&
            action != @selector(paste:) && action != @selector(pasteAsPlainText:)) continue;
        NSMenuItem *edit = [menu addItemWithTitle:item.title action:action keyEquivalent:@""];
        edit.target = self;
    }
    self.editMenu = menu;
    [menu popUpMenuPositioningItem:nil atLocation:[self convertPoint:event.locationInWindow fromView:nil] inView:self];
    self.editMenu = nil;
}
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender { (void)sender; return NSDragOperationNone; }
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender { (void)sender; return NO; }
@end

@interface WorkInspectorPanel : NSView <WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler>
@property(nonatomic, weak) NSView *host;
@property(nonatomic, strong) WorkPanelPage *page;
@property(nonatomic, strong) id editKeyMonitor;
@property(nonatomic, strong) WKContentWorld *bridgeWorld;
@property(nonatomic, strong) WKNavigation *entryNavigation;
@property(nonatomic, copy) NSString *componentHTML;
@property(nonatomic, copy) NSString *themeJSON;
@property(nonatomic) const void *context;
@property(nonatomic) WorkPanelCall callback;
@property(nonatomic) BOOL allowEntry;
@property(nonatomic) BOOL allowComponent;
@property(nonatomic) BOOL bridgeLoaded;
@property(nonatomic) BOOL bridgeReady;
- (void)startWithBridge:(NSString *)bridge;
- (void)restoreFocus;
- (void)revoke;
@end

@implementation WorkInspectorPanel
- (BOOL)isFlipped { return YES; }

- (void)startWithBridge:(NSString *)bridge {
    self.wantsLayer = YES;
    self.layer.masksToBounds = YES;
    WKWebViewConfiguration *configuration = [WKWebViewConfiguration new];
    configuration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    configuration.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    configuration.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeAll;
    self.bridgeWorld = [WKContentWorld worldWithName:@"WorkInspectorPanel"];
    WKUserContentController *controller = configuration.userContentController;
    [controller addUserScript:[[WKUserScript alloc] initWithSource:bridge
        injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES
        inContentWorld:self.bridgeWorld]];
    [controller addScriptMessageHandler:self contentWorld:self.bridgeWorld name:handlerName];

    self.page = [[WorkPanelPage alloc] initWithFrame:self.bounds configuration:configuration];
    self.page.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    self.page.allowsLinkPreview = NO;
    self.page.navigationDelegate = self;
    self.page.UIDelegate = self;
    [self.page unregisterDraggedTypes];
    if (@available(macOS 13.3, *)) self.page.inspectable = NO;
    [self addSubview:self.page];

    __weak WorkInspectorPanel *weakPanel = self;
    withPanelRules(^(WKContentRuleList *rules) {
        WorkInspectorPanel *panel = weakPanel;
        if (!panel.callback) return;
        if (!rules) {
            [panel fail];
            return;
        }
        [panel.page.configuration.userContentController addContentRuleList:rules];
        panel.allowEntry = YES;
        panel.entryNavigation = [panel.page loadHTMLString:outerDocument baseURL:nil];
        if (!panel.entryNavigation) [panel fail];
    });
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 8 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        WorkInspectorPanel *panel = weakPanel;
        if (panel.callback && !panel.bridgeReady) [panel fail];
    });
}

- (void)webView:(WKWebView *)page decidePolicyForNavigationAction:(WKNavigationAction *)action
    decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    WKNavigationActionPolicy policy = WKNavigationActionPolicyCancel;
    WKFrameInfo *target = action.targetFrame;
    BOOL download = NO;
    if (@available(macOS 11.3, *)) download = action.shouldPerformDownload;
    if (self.callback && page == self.page && target && !download && action.navigationType == WKNavigationTypeOther) {
        NSString *url = action.request.URL.absoluteString;
        if (target.isMainFrame && self.allowEntry && [url isEqualToString:@"about:blank"]) {
            self.allowEntry = NO;
            policy = WKNavigationActionPolicyAllow;
        } else if (!target.isMainFrame && self.allowComponent && self.bridgeLoaded &&
                   [url isEqualToString:@"about:srcdoc"]) {
            self.allowComponent = NO;
            policy = WKNavigationActionPolicyAllow;
        }
    }
    decide(policy);
}

- (void)webView:(WKWebView *)page decidePolicyForNavigationResponse:(WKNavigationResponse *)navigation
    decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    NSString *expected = navigation.isForMainFrame ? @"about:blank" : @"about:srcdoc";
    BOOL allow = self.callback && page == self.page && navigation.canShowMIMEType &&
        [navigation.response.URL.absoluteString isEqualToString:expected];
    decide(allow ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}

- (void)webView:(WKWebView *)page didFinishNavigation:(WKNavigation *)navigation {
    if (!self.callback || page != self.page || navigation != self.entryNavigation || self.bridgeLoaded) return;
    self.bridgeLoaded = YES;
    self.allowComponent = YES;
    __weak WorkInspectorPanel *weakPanel = self;
    // Static JavaScript and argument binding keep untrusted HTML out of the source code.
    [page callAsyncJavaScript:@"globalThis.workInspectorPanelMount(html);" arguments:@{@"html": self.componentHTML}
        inFrame:nil inContentWorld:self.bridgeWorld completionHandler:^(__unused id result, NSError *error) {
            if (error && weakPanel.callback) [weakPanel fail];
        }];
    self.componentHTML = nil;
}

- (void)webView:(WKWebView *)page didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (page == self.page && navigation == self.entryNavigation && !self.bridgeLoaded) [self fail];
}

- (void)webView:(WKWebView *)page didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (page == self.page && navigation == self.entryNavigation && !self.bridgeLoaded) [self fail];
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)page {
    if (page == self.page) [self fail];
}

- (void)webView:(WKWebView *)page navigationAction:(WKNavigationAction *)action didBecomeDownload:(WKDownload *)download API_AVAILABLE(macos(11.3)) {
    [download cancel:nil];
}

- (void)webView:(WKWebView *)page navigationResponse:(WKNavigationResponse *)response didBecomeDownload:(WKDownload *)download API_AVAILABLE(macos(11.3)) {
    [download cancel:nil];
}

- (WKWebView *)webView:(WKWebView *)page createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration
    forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    return nil;
}

- (void)webView:(WKWebView *)page requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
    initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type
    decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(12.0)) {
    decide(WKPermissionDecisionDeny);
}

- (void)webView:(WKWebView *)page requestGeolocationPermissionForOrigin:(WKSecurityOrigin *)origin
    initiatedByFrame:(WKFrameInfo *)frame decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(12.0)) {
    decide(WKPermissionDecisionDeny);
}

- (void)webView:(WKWebView *)page runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters
    initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSArray<NSURL *> *))complete {
    complete(nil);
}

- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    if (!self.callback || !self.bridgeLoaded || message.webView != self.page || !message.frameInfo.isMainFrame ||
        controller != self.page.configuration.userContentController || ![message.name isEqualToString:handlerName] ||
        ![message.body isKindOfClass:NSString.class]) return;
    NSString *body = message.body;
    if ([body isEqualToString:@"ready"]) {
        if (self.bridgeReady) return;
        self.bridgeReady = YES;
        self.page.editingEnabled = YES;
        // GPUI handles key equivalents on the parent before WKWebView sees them.
        __weak WorkPanelPage *page = self.page;
        self.editKeyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
            handler:^NSEvent *(NSEvent *event) {
                return [page handleEditKey:event] ? nil : event;
            }];
        [self sendTheme];
        return;
    }
    if (!self.bridgeReady || body.length > maxMessageBytes) return;
    NSData *bytes = [body dataUsingEncoding:NSUTF8StringEncoding];
    if (!bytes.length || bytes.length > maxMessageBytes) return;
    self.callback(self.context, bytes.bytes, bytes.length);
}

- (void)sendTheme {
    if (!self.callback || !self.bridgeReady || !self.themeJSON) return;
    [self.page callAsyncJavaScript:@"globalThis.workInspectorPanelTheme(json);"
        arguments:@{@"json": self.themeJSON} inFrame:nil inContentWorld:self.bridgeWorld completionHandler:nil];
}

- (void)restoreFocus {
    [self.page.editMenu cancelTracking];
    NSResponder *responder = self.window.firstResponder;
    if ([responder isKindOfClass:NSView.class] && [(NSView *)responder isDescendantOf:self]) {
        [self.window makeFirstResponder:self.host];
    }
}

- (void)revoke {
    self.page.editingEnabled = NO;
    [self.page.editHistory removeAllActions];
    if (self.editKeyMonitor) {
        [NSEvent removeMonitor:self.editKeyMonitor];
        self.editKeyMonitor = nil;
    }
    self.callback = NULL;
    self.context = NULL;
    self.bridgeLoaded = NO;
    self.bridgeReady = NO;
    self.allowEntry = NO;
    self.allowComponent = NO;
    self.componentHTML = nil;
    self.themeJSON = nil;
    self.entryNavigation = nil;
    WKWebView *page = self.page;
    [page.configuration.userContentController removeScriptMessageHandlerForName:handlerName contentWorld:self.bridgeWorld];
    page.navigationDelegate = nil;
    page.UIDelegate = nil;
    [page stopLoading];
    [self restoreFocus];
    [page removeFromSuperview];
    self.page = nil;
}

- (void)fail {
    if (self.callback) self.callback(self.context, NULL, 0);
    [self revoke];
}

@end

void *work_panel_create(void *host, const uint8_t *html, size_t htmlLength, const uint8_t *bridge,
                        size_t bridgeLength, const void *context, WorkPanelCall callback) {
    if (!NSThread.isMainThread || !host) return NULL;
    NSString *component = [[NSString alloc] initWithBytes:html length:htmlLength encoding:NSUTF8StringEncoding];
    NSString *script = [[NSString alloc] initWithBytes:bridge length:bridgeLength encoding:NSUTF8StringEncoding];
    if (!component || !script) return NULL;
    WorkInspectorPanel *panel = [[WorkInspectorPanel alloc] initWithFrame:NSZeroRect];
    panel.host = (__bridge NSView *)host;
    panel.componentHTML = component;
    panel.context = context;
    panel.callback = callback;
    [panel startWithBridge:script];
    return (__bridge_retained void *)panel;
}

void work_panel_mount(void *raw, void *parent, double x, double y, double width, double height) {
    WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)raw;
    NSView *host = (__bridge NSView *)parent;
    if (!host || host != panel.host || !isfinite(x) || !isfinite(y) || !isfinite(width) || !isfinite(height) ||
        width <= 0 || height <= 0) {
        [panel restoreFocus];
        panel.hidden = YES;
        return;
    }
    NSRect bounds = host.bounds;
    NSRect frame = NSMakeRect(NSMinX(bounds) + x, host.flipped ? NSMinY(bounds) + y : NSMaxY(bounds) - y - height,
                              width, height);
    if (!NSEqualRects(panel.frame, frame)) panel.frame = frame;
    if (panel.superview != host) [host addSubview:panel];
    panel.hidden = NO;
}

void work_panel_reply(void *raw, const uint8_t *json, size_t length) {
    WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)raw;
    if (!panel.callback || !panel.bridgeLoaded) return;
    NSString *response = [[NSString alloc] initWithBytes:json length:length encoding:NSUTF8StringEncoding];
    if (!response) return;
    [panel.page callAsyncJavaScript:@"globalThis.workInspectorPanelReply(json);" arguments:@{@"json": response}
        inFrame:nil inContentWorld:panel.bridgeWorld completionHandler:nil];
}

void work_panel_theme(void *raw, const uint8_t *json, size_t length) {
    WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)raw;
    if (!panel.callback) return;
    NSString *theme = [[NSString alloc] initWithBytes:json length:length encoding:NSUTF8StringEncoding];
    if (!theme || [panel.themeJSON isEqualToString:theme]) return;
    panel.themeJSON = theme;
    [panel sendTheme];
}

void work_panel_event(void *raw, const uint8_t *json, size_t length) {
    WorkInspectorPanel *panel = (__bridge WorkInspectorPanel *)raw;
    if (!panel.callback || !panel.bridgeReady) return;
    NSString *event = [[NSString alloc] initWithBytes:json length:length encoding:NSUTF8StringEncoding];
    if (!event) return;
    [panel.page callAsyncJavaScript:@"globalThis.workInspectorPanelEvent(json);" arguments:@{@"json": event}
        inFrame:nil inContentWorld:panel.bridgeWorld completionHandler:nil];
}

void work_panel_destroy(void *raw) {
    WorkInspectorPanel *panel = (__bridge_transfer WorkInspectorPanel *)raw;
    [panel revoke];
    [panel removeFromSuperview];
}
