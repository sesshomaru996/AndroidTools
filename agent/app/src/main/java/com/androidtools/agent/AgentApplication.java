package com.androidtools.agent;

import android.app.Application;
import android.content.pm.ApplicationInfo;
import android.util.Log;
import java.io.IOException;

public final class AgentApplication extends Application {
    private ControlServer controlServer;

    @Override
    public void onCreate() {
        super.onCreate();
        // Only the debug variant supports adb run-as for credential provisioning.
        if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            try {
                controlServer = new ControlServer(this);
            } catch (IOException error) {
                Log.e("AndroidToolsAgent", "Could not open the ADB control socket", error);
            }
        }
    }

    boolean controlAvailable() {
        return controlServer != null;
    }
}
