package com.statica;
import android.content.ClipData;
import android.os.IBinder;
import java.lang.reflect.Method;
public class Clip {
  public static void main(String[] args) throws Exception {
    Object binder = Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "clipboard");
    Object iface = Class.forName("android.content.IClipboard$Stub").getMethod("asInterface", IBinder.class).invoke(null, binder);
    String pkg = "com.android.shell";
    try {
      if (args.length > 0 && args[0].equals("set")) {
        Method m = iface.getClass().getMethod("setPrimaryClip", ClipData.class, String.class, String.class, int.class, int.class);
        m.invoke(iface, ClipData.newPlainText("statica", args[1]), pkg, null, 0, 0);
        System.out.println("set");
      } else {
        Method m = iface.getClass().getMethod("getPrimaryClip", String.class, String.class, int.class, int.class);
        ClipData c = (ClipData) m.invoke(iface, pkg, null, 0, 0);
        CharSequence t = (c != null && c.getItemCount() > 0) ? c.getItemAt(0).getText() : null;
        System.out.println(t == null ? "" : t.toString());
      }
    } catch (Throwable t) { System.out.println("ERR " + t); }
    System.exit(0);
  }
}
