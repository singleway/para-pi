import 'dart:async';
import 'dart:convert';
import 'dart:io';

// The gate uses the framework Material controls shared by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'work_language.dart';

/// Bundled gateway endpoints, mirroring the `PARA_PI_GATEWAY_*` defaults in
/// `config/downloads.json`. The desktop app reads the same defaults from the
/// bundled download settings; mobile carries them as constants because the
/// settings file is desktop-only.
const String gatewayLoginUrl = 'https://py.uzz.edu.cn/v1/login';
const String gatewayBaseUrl = 'https://py.uzz.edu.cn/v1';

/// The provider id registered on nodes, matching the desktop constant in
/// `apps/work-desktop/src/gateway.rs`.
const String gatewayProviderId = 'llm-gateway';

/// Why a login attempt failed. The UI localizes each variant.
enum GatewayLoginFailure {
  emptyForm,
  network,
  unauthorized,
  forbidden,
  unavailable,
  storage,
  registration,
  invalid,
}

/// Localized (chinese, english) text for a login failure; mirrors desktop.
(String, String) gatewayFailureText(
  GatewayLoginFailure failure,
) => switch (failure) {
  GatewayLoginFailure.emptyForm => (
    '请输入账号和密码。',
    'Enter your account and password.',
  ),
  GatewayLoginFailure.network => (
    '无法连接登录服务器，请检查网络后重试。',
    'Cannot reach the login server. Check your network and retry.',
  ),
  GatewayLoginFailure.unauthorized => (
    '登录端点拒绝了请求（401）：网关可能是旧版本，或前置 WAF 未放行 POST /v1/login。',
    'The login endpoint demanded a key (401): the gateway may be an older build, or its WAF has not whitelisted POST /v1/login.',
  ),
  GatewayLoginFailure.forbidden => (
    '账号或密码错误。',
    'Incorrect account or password.',
  ),
  GatewayLoginFailure.unavailable => (
    '网关服务暂时不可用（503），请稍后重试。',
    'The gateway service is temporarily unavailable (503). Try again later.',
  ),
  GatewayLoginFailure.storage => (
    '登录成功，但凭据未能保存。请检查系统钥匙串后重试。',
    'Signed in, but the credential could not be saved. Check the system keychain and retry.',
  ),
  GatewayLoginFailure.registration => (
    '登录成功，但服务商注册失败，请重试。',
    'Signed in, but the provider could not be registered. Retry.',
  ),
  GatewayLoginFailure.invalid => (
    '网关返回了异常响应，请重试。',
    'The gateway returned an unexpected response. Retry.',
  ),
};

/// A logged-in gateway account: the user id and its stable API key.
class GatewayAccount {
  const GatewayAccount({required this.id, required this.apiKey});

  final String id;
  final String apiKey;
}

class GatewayLoginException implements Exception {
  const GatewayLoginException(this.failure);

  final GatewayLoginFailure failure;

  @override
  String toString() => 'GatewayLoginException(${failure.name})';
}

/// Parses a login response; throws [GatewayLoginException] on failure.
GatewayAccount parseGatewayLoginResponse(int status, String body) {
  switch (status) {
    case 200:
      break;
    case 401:
      throw const GatewayLoginException(GatewayLoginFailure.unauthorized);
    case 403:
      throw const GatewayLoginException(GatewayLoginFailure.forbidden);
    case 503:
      throw const GatewayLoginException(GatewayLoginFailure.unavailable);
    default:
      throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  final Object? decoded;
  try {
    decoded = jsonDecode(body);
  } on FormatException {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  if (decoded is! Map<String, Object?>) {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  final id = (decoded['id'] as String? ?? '').trim();
  final apiKey = (decoded['api_key'] as String? ?? '').trim();
  if (id.isEmpty || apiKey.isEmpty) {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  return GatewayAccount(id: id, apiKey: apiKey);
}

/// Parses an OpenAI-compatible model listing; drops duplicates, keeps order.
List<String> parseGatewayModelsResponse(int status, String body) {
  if (status == 401) {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  if (status != 200) {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  final Object? decoded;
  try {
    decoded = jsonDecode(body);
  } on FormatException {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  final data = decoded is Map<String, Object?> ? decoded['data'] : null;
  if (data is! List<Object?>) {
    throw const GatewayLoginException(GatewayLoginFailure.invalid);
  }
  final ids = <String>[];
  for (final item in data) {
    final id = item is Map<String, Object?>
        ? (item['id'] as String? ?? '').trim()
        : '';
    if (id.isEmpty || ids.contains(id)) {
      if (id.isEmpty) {
        throw const GatewayLoginException(GatewayLoginFailure.invalid);
      }
      continue;
    }
    ids.add(id);
  }
  return ids;
}

/// The secure storage abstraction so tests can inject a fake.
abstract class GatewaySecureStorage {
  Future<String?> read();

  Future<void> write(String value);

  Future<void> delete();
}

class FlutterGatewaySecureStorage implements GatewaySecureStorage {
  const FlutterGatewaySecureStorage();

  static const FlutterSecureStorage _storage = FlutterSecureStorage();
  static const String _key = 'gateway-account';

  @override
  Future<String?> read() => _storage.read(key: _key);

  @override
  Future<void> write(String value) => _storage.write(key: _key, value: value);

  @override
  Future<void> delete() => _storage.delete(key: _key);
}

/// The saved account in the operating system credential store.
class GatewayAccountStore {
  const GatewayAccountStore(this.storage);

  final GatewaySecureStorage storage;

  Future<GatewayAccount?> load() async {
    // No internal timeout: the caller runs a cancellable watchdog so a test
    // dispose cannot leave a pending timer behind.
    final raw = await storage.read();
    if (raw == null) return null;
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, Object?>) return null;
      final id = (decoded['id'] as String? ?? '').trim();
      final apiKey = (decoded['apiKey'] as String? ?? '').trim();
      if (id.isEmpty || apiKey.isEmpty) return null;
      return GatewayAccount(id: id, apiKey: apiKey);
    } on FormatException {
      return null;
    }
  }

  Future<void> save(GatewayAccount account) =>
      storage.write(jsonEncode({'id': account.id, 'apiKey': account.apiKey}));

  Future<void> forget() => storage.delete();
}

/// Talks to the gateway login endpoint and the OpenAI-compatible API.
class GatewayLoginClient {
  static const Duration _timeout = Duration(seconds: 15);

  Future<GatewayAccount> login(String url, String id, String password) async {
    final client = HttpClient()..connectionTimeout = _timeout;
    try {
      final request = await client.postUrl(Uri.parse(url));
      request.headers.contentType = ContentType.json;
      request.add(utf8.encode(jsonEncode({'id': id, 'password': password})));
      final response = await request.close().timeout(_timeout);
      final body = await response
          .transform(const Utf8Decoder())
          .join()
          .timeout(_timeout);
      return parseGatewayLoginResponse(response.statusCode, body);
    } on TimeoutException {
      throw const GatewayLoginException(GatewayLoginFailure.network);
    } on HttpException {
      throw const GatewayLoginException(GatewayLoginFailure.network);
    } on SocketException {
      throw const GatewayLoginException(GatewayLoginFailure.network);
    } finally {
      client.close(force: true);
    }
  }

  Future<List<String>> fetchModels(String baseUrl, String apiKey) async {
    final client = HttpClient()..connectionTimeout = _timeout;
    try {
      final base = baseUrl.endsWith('/')
          ? baseUrl.substring(0, baseUrl.length - 1)
          : baseUrl;
      final url = Uri.parse('$base/models');
      final request = await client.getUrl(url);
      request.headers.set('Authorization', 'Bearer $apiKey');
      final response = await request.close().timeout(_timeout);
      final body = await response
          .transform(const Utf8Decoder())
          .join()
          .timeout(_timeout);
      return parseGatewayModelsResponse(response.statusCode, body);
    } on TimeoutException {
      throw const GatewayLoginException(GatewayLoginFailure.invalid);
    } on HttpException {
      throw const GatewayLoginException(GatewayLoginFailure.invalid);
    } on SocketException {
      throw const GatewayLoginException(GatewayLoginFailure.invalid);
    } finally {
      client.close(force: true);
    }
  }
}

/// The fullscreen login gate shown until an account is saved. Mirrors the
/// desktop gate: id + password fields, error text, sign-in and quit actions.
class GatewayGateView extends StatefulWidget {
  const GatewayGateView({
    required this.submitting,
    required this.error,
    required this.onSignIn,
    super.key,
  });

  final bool submitting;
  final GatewayLoginFailure? error;
  final Future<void> Function(String id, String password) onSignIn;

  @override
  State<GatewayGateView> createState() => _GatewayGateViewState();
}

class _GatewayGateViewState extends State<GatewayGateView> {
  final TextEditingController _id = TextEditingController();
  final TextEditingController _password = TextEditingController();

  @override
  void dispose() {
    _id.dispose();
    _password.dispose();
    super.dispose();
  }

  void _submit() {
    if (widget.submitting) return;
    // Empty fields are validated by the parent, which renders the error and
    // keeps a single code path.
    widget.onSignIn(_id.text.trim(), _password.text.trim());
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    String? errorText;
    if (widget.error case final failure?) {
      final (chinese, english) = gatewayFailureText(failure);
      errorText = context.tr(chinese, english);
    }
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 32, vertical: 24),
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  Text(
                    'ParaPi',
                    style: theme.textTheme.headlineSmall?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Text(
                    context.tr(
                      '登录网关账号以开始使用',
                      'Sign in with your gateway account',
                    ),
                    style: theme.textTheme.bodyMedium?.copyWith(
                      color: theme.colorScheme.onSurfaceVariant,
                    ),
                  ),
                  const SizedBox(height: 24),
                  TextField(
                    controller: _id,
                    enabled: !widget.submitting,
                    decoration: InputDecoration(
                      labelText: context.tr('账号', 'Account'),
                    ),
                    textInputAction: TextInputAction.next,
                  ),
                  const SizedBox(height: 12),
                  TextField(
                    controller: _password,
                    enabled: !widget.submitting,
                    obscureText: true,
                    decoration: InputDecoration(
                      labelText: context.tr('密码', 'Password'),
                    ),
                    textInputAction: TextInputAction.done,
                    onSubmitted: (_) => _submit(),
                  ),
                  if (errorText case final text?) ...[
                    const SizedBox(height: 12),
                    Text(
                      text,
                      style: theme.textTheme.bodySmall?.copyWith(
                        color: theme.colorScheme.error,
                      ),
                    ),
                  ],
                  const SizedBox(height: 24),
                  FilledButton(
                    onPressed: widget.submitting ? null : _submit,
                    child: Text(
                      widget.submitting
                          ? context.tr('登录中…', 'Signing in…')
                          : context.tr('登录', 'Sign in'),
                    ),
                  ),
                  const SizedBox(height: 8),
                  TextButton(
                    onPressed: widget.submitting
                        ? null
                        : () => SystemNavigator.pop(),
                    child: Text(context.tr('退出', 'Quit')),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
