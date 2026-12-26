@TestOn('vm')
library;

import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:nestling/monitor/relay_bridge.dart';

/// Against a running server: NESTLING_TEST_SERVER=http://127.0.0.1:8080 NESTLING_TEST_TOKEN=…
/// (skipped otherwise). A TURN Allocate through the bridge gets the relay's answer (asking for the
/// password), carried over the WebSocket.
void main() {
  final server = Platform.environment['NESTLING_TEST_SERVER'];
  final token = Platform.environment['NESTLING_TEST_TOKEN'];

  test('carries TURN over TCP through the WebSocket', () async {
    final base = Uri.parse(server!);
    final url = base.replace(scheme: base.scheme == 'https' ? 'wss' : 'ws', path: '/api/v1/monitor/relay');
    final bridge = (await RelayBridge.start(url, token!))!;
    final socket = await Socket.connect(InternetAddress.loopbackIPv4, bridge.port);
    // Allocate (0x0003), REQUESTED-TRANSPORT UDP; sent in two pieces, as TCP may.
    final msg = BytesBuilder()
      ..add([0x00, 0x03, 0x00, 0x08, 0x21, 0x12, 0xa4, 0x42])
      ..add(List.generate(12, (i) => i + 1))
      ..add([0x00, 0x19, 0x00, 0x04, 17, 0, 0, 0]);
    final bytes = msg.toBytes();
    socket.add(bytes.sublist(0, 5));
    await socket.flush();
    await Future<void>.delayed(const Duration(milliseconds: 50));
    socket.add(bytes.sublist(5));
    final answer = await socket.first.timeout(const Duration(seconds: 10));
    // An Allocate error response (0x0113) with the same transaction id.
    expect(answer.sublist(0, 2), [0x01, 0x13]);
    expect(answer.sublist(8, 20), List.generate(12, (i) => i + 1));
    socket.destroy();
    await bridge.close();
  }, skip: server == null || token == null ? 'set NESTLING_TEST_SERVER and NESTLING_TEST_TOKEN' : false);
}
