package org.maplibre.mln;

import android.net.ConnectivityManager;
import android.net.Network;

/**
 * Minimal {@link ConnectivityManager.NetworkCallback} bridge loaded into ART
 * by {@code storage/network_monitor/android.rs}.
 *
 * <p>Regenerate {@code network_callback_bridge.dex} with
 * {@code mise -E target-android run generate:android-network-dex}.
 */
public final class NetworkCallbackBridge
    extends ConnectivityManager.NetworkCallback {
  public final long id;

  public NetworkCallbackBridge(long id) {
    super();
    this.id = id;
  }

  @Override
  public native void onAvailable(Network network);

  @Override
  public native void onLost(Network network);
}
