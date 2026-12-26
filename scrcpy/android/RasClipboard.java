import android.content.ClipData;
import android.os.IBinder;
import android.util.Base64;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;

// One-shot shell process. Never print clipboard contents except in response to "read".
public final class RasClipboard {
    // IClipboard gained attributionTag, userId and deviceId across Android releases.
    static Object call(String name, ClipData clip) throws Exception {
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, "clipboard");
        Object service = Class.forName("android.content.IClipboard$Stub")
                .getMethod("asInterface", IBinder.class).invoke(null, binder);
        for (Method method : Class.forName("android.content.IClipboard").getMethods()) {
            if (!method.getName().equals(name)) continue;
            Class<?>[] types = method.getParameterTypes();
            Object[] args = new Object[types.length];
            boolean attributed = false;
            for (int i = 0; i < types.length; i++) {
                if (types[i] == ClipData.class) args[i] = clip;
                else if (types[i] == String.class) {
                    args[i] = attributed ? null : "com.android.shell";
                    attributed = true;
                } else if (types[i] == int.class) args[i] = 0;
                else throw new UnsupportedOperationException(name);
            }
            return method.invoke(service, args);
        }
        throw new NoSuchMethodException(name);
    }

    public static void main(String[] args) throws Exception {
        android.os.Looper.prepareMainLooper();
        if ("probe".equals(args[0])) {
            call("hasPrimaryClip", null);
            System.out.println("OK");
        } else if ("read".equals(args[0])) {
            ClipData clip = (ClipData) call("getPrimaryClip", null);
            CharSequence text = clip == null || clip.getItemCount() == 0 ? null : clip.getItemAt(0).getText();
            if (text == null) throw new IllegalStateException("No readable clipboard text");
            byte[] bytes = text.toString().getBytes(StandardCharsets.UTF_8);
            System.out.println("TEXT:" + Base64.encodeToString(bytes, Base64.NO_WRAP));
        } else if ("write".equals(args[0])) {
            String line = new java.io.BufferedReader(new java.io.InputStreamReader(System.in)).readLine();
            String text = new String(Base64.decode(line, Base64.DEFAULT), StandardCharsets.UTF_8);
            call("setPrimaryClip", ClipData.newPlainText("AndroidTools", text));
            System.out.println("OK");
        }
    }
}
