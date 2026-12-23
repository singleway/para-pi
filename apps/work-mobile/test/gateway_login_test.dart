// The gate flow test uses the framework Material widgets.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/main.dart';
import 'package:work_mobile/src/gateway_login.dart';
import 'package:work_mobile/src/work_language.dart';

class _FakeStorage implements GatewaySecureStorage {
  String? value;

  @override
  Future<String?> read() async => value;

  @override
  Future<void> write(String next) async => value = next;

  @override
  Future<void> delete() async => value = null;
}

class _EmptyStorage implements GatewaySecureStorage {
  @override
  Future<String?> read() async => null;

  @override
  Future<void> write(String value) async {}

  @override
  Future<void> delete() async {}
}

class _FakeClient extends GatewayLoginClient {
  @override
  Future<GatewayAccount> login(String url, String id, String password) async =>
      const GatewayAccount(id: 'alice', apiKey: 'sk-1');

  @override
  Future<List<String>> fetchModels(String baseUrl, String apiKey) async =>
      const [];
}

void main() {
  group('parseGatewayLoginResponse', () {
    test('maps status codes to failure variants', () {
      final ok = '{"id":"alice","api_key":"sk-abc"}';
      expect(parseGatewayLoginResponse(200, ok).id, 'alice');
      for (final entry in <int, GatewayLoginFailure>{
        401: GatewayLoginFailure.unauthorized,
        403: GatewayLoginFailure.forbidden,
        503: GatewayLoginFailure.unavailable,
        404: GatewayLoginFailure.invalid,
        500: GatewayLoginFailure.invalid,
      }.entries) {
        try {
          parseGatewayLoginResponse(entry.key, ok);
          fail('status ${entry.key} must throw');
        } on GatewayLoginException catch (error) {
          expect(error.failure, entry.value);
        }
      }
    });

    test('requires both fields and trims whitespace', () {
      expect(
        () => parseGatewayLoginResponse(200, '{"id":"a"}'),
        throwsA(isA<GatewayLoginException>()),
      );
      expect(
        () => parseGatewayLoginResponse(200, '{"id":"a","api_key":" "}'),
        throwsA(isA<GatewayLoginException>()),
      );
      expect(
        () => parseGatewayLoginResponse(200, 'not json'),
        throwsA(isA<GatewayLoginException>()),
      );
      final account = parseGatewayLoginResponse(
        200,
        '{"id":" a ","api_key":" sk-1 "}',
      );
      expect(account.id, 'a');
      expect(account.apiKey, 'sk-1');
    });
  });

  group('parseGatewayModelsResponse', () {
    test('keeps order and drops duplicates', () {
      const body =
          '{"object":"list","data":[{"id":"fast"},{"id":"gpt-x"},{"id":"fast"}]}';
      expect(parseGatewayModelsResponse(200, body), ['fast', 'gpt-x']);
    });

    test('rejects malformed payloads and statuses', () {
      const body = '{"object":"list","data":[{"id":"fast"}]}';
      expect(
        () => parseGatewayModelsResponse(200, '{}'),
        throwsA(isA<GatewayLoginException>()),
      );
      expect(
        () => parseGatewayModelsResponse(200, '{"data":[{"nope":1}]}'),
        throwsA(isA<GatewayLoginException>()),
      );
      expect(
        () => parseGatewayModelsResponse(401, body),
        throwsA(isA<GatewayLoginException>()),
      );
      expect(
        () => parseGatewayModelsResponse(429, body),
        throwsA(isA<GatewayLoginException>()),
      );
    });
  });

  group('GatewayAccountStore', () {
    test('round-trips and rejects incomplete payloads', () async {
      final store = GatewayAccountStore(_FakeStorage());
      expect(await store.load(), isNull);
      await store.save(const GatewayAccount(id: 'alice', apiKey: 'sk-1'));
      final loaded = await store.load();
      expect(loaded?.id, 'alice');
      expect(loaded?.apiKey, 'sk-1');
      await store.forget();
      expect(await store.load(), isNull);

      final broken = _FakeStorage()..value = '{"id":""}';
      expect(await GatewayAccountStore(broken).load(), isNull);
    });
  });

  testWidgets('gate submits trimmed credentials and shows failures', (
    tester,
  ) async {
    final submissions = <(String, String)>[];
    await tester.pumpWidget(
      WorkLanguageScope(
        language: WorkLanguage.english,
        select: (_) async => true,
        child: MaterialApp(
          home: GatewayGateView(
            submitting: false,
            error: GatewayLoginFailure.forbidden,
            onSignIn: (id, password) async => submissions.add((id, password)),
          ),
        ),
      ),
    );
    expect(find.text('Sign in'), findsOneWidget);
    expect(find.text('Incorrect account or password.'), findsOneWidget);
    await tester.enterText(find.byType(TextField).first, ' alice ');
    await tester.enterText(find.byType(TextField).last, ' secret ');
    await tester.tap(find.text('Sign in'));
    await tester.pump();
    expect(submissions, [('alice', 'secret')]);
  });

  testWidgets('home gates until the account is saved', (tester) async {
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkHome(
          gatewayStore: GatewayAccountStore(_EmptyStorage()),
          gatewayClient: _FakeClient(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('登录'), findsOneWidget);
    await tester.enterText(find.byType(TextField).first, 'alice');
    await tester.enterText(find.byType(TextField).last, 'secret');
    await tester.tap(find.text('登录'));
    await tester.pumpAndSettle();
    expect(find.text('登录'), findsNothing);
  });

  testWidgets('home skips the gate when an account is already saved', (
    tester,
  ) async {
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkHome(
          gatewayStore: GatewayAccountStore(
            _FakeStorage()..value = '{"id":"alice","apiKey":"sk-1"}',
          ),
          gatewayClient: _FakeClient(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    // A saved account lifts the gate at startup — the returning-user path,
    // distinct from the sign-in flow above.
    expect(find.text('登录'), findsNothing);
  });
}
