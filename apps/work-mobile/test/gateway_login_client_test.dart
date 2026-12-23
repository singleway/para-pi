import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/gateway_login.dart';

void main() {
  group('GatewayLoginClient', () {
    test('posts the id/password pair and parses the key', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      var received = '';
      var path = '';
      final request = server.listen((event) async {
        final body = await utf8.decoder.bind(event).join();
        event.response.headers.contentType = ContentType.json;
        event.response.write('{"id":"alice","api_key":"sk-issued"}');
        await event.response.close();
        received = body;
        path = event.uri.path;
      });
      final account = await GatewayLoginClient().login(
        'http://${server.address.address}:${server.port}/v1/login',
        'alice',
        'secret',
      );
      expect(account.id, 'alice');
      expect(account.apiKey, 'sk-issued');
      expect(received, '{"id":"alice","password":"secret"}');
      expect(path, '/v1/login');
      await request.cancel();
      await server.close(force: true);
    });

    test('sends the bearer key for model listings', () async {
      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      var authorization = '';
      final request = server.listen((event) async {
        authorization = event.headers.value('Authorization') ?? '';
        event.response.headers.contentType = ContentType.json;
        event.response.write('{"data":[{"id":"m1"}]}');
        await event.response.close();
      });
      final models = await GatewayLoginClient().fetchModels(
        'http://${server.address.address}:${server.port}/v1',
        'sk-test',
      );
      expect(models, ['m1']);
      expect(authorization, 'Bearer sk-test');
      await request.cancel();
      await server.close(force: true);
    });
  });
}
