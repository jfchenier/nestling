/// No local bridge in a browser (see relay_bridge.dart).
class RelayBridge {
  RelayBridge._();

  int get port => 0;

  static Future<RelayBridge?> start(Uri url, String token) async => null;

  Future<void> close() async {}
}
