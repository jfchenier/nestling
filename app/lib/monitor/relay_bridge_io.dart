import 'dart:async';
import 'dart:io';

/// A local TCP server for libwebrtc's `turn:127.0.0.1:<port>?transport=tcp`; each connection is
/// carried to the server in a WebSocket of its own (see relay_bridge.dart).
class RelayBridge {
  RelayBridge._(this._server, this._url, this._token) {
    _server.listen(_bridge);
  }

  final ServerSocket _server;
  final Uri _url;
  final String _token;
  final _open = <Socket, WebSocket?>{};

  /// The local port libwebrtc connects to.
  int get port => _server.port;

  /// [url] is the relay's WebSocket address (`wss://…/api/v1/monitor/relay`).
  static Future<RelayBridge?> start(Uri url, String token) async {
    final server = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
    return RelayBridge._(server, url, token);
  }

  Future<void> _bridge(Socket socket) async {
    _open[socket] = null;
    socket.setOption(SocketOption.tcpNoDelay, true);
    // What libwebrtc sends before the WebSocket is open waits here.
    final early = <List<int>>[];
    WebSocket? ws;
    var closed = false;
    void closeBoth() {
      if (closed) return;
      closed = true;
      _open.remove(socket);
      ws?.close();
      socket.destroy();
    }

    socket.listen(
      (data) => ws == null ? early.add(data) : ws.add(data),
      onDone: closeBoth,
      onError: (_) => closeBoth(),
      cancelOnError: true,
    );
    try {
      ws = await WebSocket.connect(_url.toString(), headers: {'authorization': 'Bearer $_token'}).timeout(const Duration(seconds: 15));
    } catch (_) {
      closeBoth();
      return;
    }
    if (closed) {
      await ws.close();
      return;
    }
    _open[socket] = ws;
    for (final d in early) {
      ws.add(d);
    }
    ws.listen(
      (data) {
        if (data is List<int>) socket.add(data);
      },
      onDone: closeBoth,
      onError: (_) => closeBoth(),
      cancelOnError: true,
    );
  }

  Future<void> close() async {
    for (final MapEntry(key: socket, value: ws) in [..._open.entries]) {
      await ws?.close();
      socket.destroy();
    }
    _open.clear();
    await _server.close();
  }
}
