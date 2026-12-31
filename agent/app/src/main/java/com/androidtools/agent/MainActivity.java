package com.androidtools.agent;

import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

public final class MainActivity extends Activity {
    private static final int VPN_CONSENT = 1;
    private TextView status;
    private Button authorize;
    private final Runnable refresh = new Runnable() {
        @Override public void run() {
            updateStatus();
            status.postDelayed(this, 1000);
        }
    };

    @Override
    public void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        LinearLayout panel = new LinearLayout(this);
        panel.setOrientation(LinearLayout.VERTICAL);
        int padding = Math.round(24 * getResources().getDisplayMetrics().density);
        panel.setPadding(padding, padding, padding, padding);
        panel.setFitsSystemWindows(true);

        TextView title = new TextView(this);
        title.setText(R.string.app_name);
        title.setTextSize(24);
        panel.addView(title);

        status = new TextView(this);
        panel.addView(status);
        authorize = new Button(this);
        authorize.setText(R.string.authorize_vpn);
        authorize.setOnClickListener(view -> {
            Intent consent = VpnService.prepare(this);
            if (consent != null) {
                startActivityForResult(consent, VPN_CONSENT);
            }
        });
        panel.addView(authorize);

        Button stop = new Button(this);
        stop.setText(R.string.stop_vpn);
        stop.setOnClickListener(view -> {
            stopService(new Intent(this, AgentVpnService.class));
            updateStatus();
        });
        panel.addView(stop);
        setContentView(panel);
    }

    @Override
    protected void onResume() {
        super.onResume();
        refresh.run();
    }

    @Override
    protected void onPause() {
        status.removeCallbacks(refresh);
        super.onPause();
    }

    private void updateStatus() {
        boolean prepared = VpnService.prepare(this) == null;
        boolean available = ((AgentApplication) getApplication()).controlAvailable();
        String state = AgentVpnService.status().optString("status", "stopped");
        status.setText(getString(R.string.status_summary,
                getString(available ? R.string.control_available : R.string.control_unavailable),
                getString(prepared ? R.string.vpn_permission_granted : R.string.vpn_permission_required),
                state));
        authorize.setEnabled(!prepared);
    }
}
