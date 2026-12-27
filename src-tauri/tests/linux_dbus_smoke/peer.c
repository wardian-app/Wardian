#include <fcntl.h>
#include <gio/gio.h>
#include <gio/gunixfdlist.h>
#include <glib-unix.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>

#define FILE_MANAGER "org.freedesktop.FileManager1"
#define PORTAL "org.freedesktop.portal.Desktop"
#define OPEN_URI "org.freedesktop.portal.OpenURI"
#define NOTIFICATIONS "org.freedesktop.Notifications"

static const char interface_xml[] =
    "<node>"
    "<interface name='" FILE_MANAGER "'>"
    "<method name='ShowItems'><arg type='as'/><arg type='s'/></method>"
    "</interface>"
    "<interface name='" OPEN_URI "'>"
    "<property name='version' type='u' access='read'/>"
    "<method name='OpenDirectory'><arg type='s'/><arg type='h'/>"
    "<arg type='a{sv}'/><arg type='o' direction='out'/></method>"
    "</interface>"
    "<interface name='" NOTIFICATIONS "'>"
    "<method name='GetCapabilities'><arg type='as' direction='out'/></method>"
    "<method name='GetServerInformation'>"
    "<arg type='s' direction='out'/><arg type='s' direction='out'/>"
    "<arg type='s' direction='out'/><arg type='s' direction='out'/></method>"
    "<method name='Notify'><arg type='s'/><arg type='u'/><arg type='s'/>"
    "<arg type='s'/><arg type='s'/><arg type='as'/><arg type='a{sv}'/>"
    "<arg type='i'/><arg type='u' direction='out'/></method>"
    "</interface>"
    "</node>";

typedef struct {
    const char *first;
    const char *second;
    const char *expected_method;
    gboolean early_response;
    guint calls;
} Fixture;

static void report(const char *event) {
    g_print("%s\n", event);
    fflush(stdout);
}

static void flush(GDBusConnection *connection) {
    g_autoptr(GError) error = NULL;
    g_dbus_connection_flush_sync(connection, NULL, &error);
    g_assert_no_error(error);
}

static void show_items(GDBusMethodInvocation *call, GVariant *args, Fixture *fixture) {
    g_auto(GStrv) uris = NULL;
    const char *startup;
    g_variant_get(args, "(^as&s)", &uris, &startup);
    g_assert_cmpuint(g_strv_length(uris), ==, 2);
    g_autofree char *first = g_filename_to_uri(fixture->first, NULL, NULL);
    g_autofree char *second = g_filename_to_uri(fixture->second, NULL, NULL);
    g_assert_nonnull(first);
    g_assert_nonnull(second);
    g_assert_cmpstr(uris[0], ==, first);
    g_assert_cmpstr(uris[1], ==, second);
    g_assert_cmpstr(startup, ==, "");
    g_dbus_method_invocation_return_value(call, NULL);
    report("show-items");
}

static void check_first_descriptor(GDBusMethodInvocation *call, gint index, const char *path) {
    GDBusMessage *message = g_dbus_method_invocation_get_message(call);
    GUnixFDList *fds = g_dbus_message_get_unix_fd_list(message);
    g_assert_nonnull(fds);
    g_assert_cmpint(g_unix_fd_list_get_length(fds), ==, 1);
    g_assert_cmpint(index, ==, 0);
    g_autoptr(GError) error = NULL;
    int fd = g_unix_fd_list_get(fds, index, &error);
    g_assert_no_error(error);
    g_assert_cmpint(fd, >=, 0);
    int flags = fcntl(fd, F_GETFL);
    g_assert_cmpint(flags, >=, 0);
    g_assert_cmpint(flags & O_ACCMODE, ==, O_RDONLY);

    struct stat received, expected;
    g_assert_cmpint(fstat(fd, &received), ==, 0);
    g_assert_cmpint(stat(path, &expected), ==, 0);
    g_assert_true(S_ISREG(received.st_mode));
    g_assert_true(received.st_dev == expected.st_dev && received.st_ino == expected.st_ino);
    close(fd);
}

static void respond(GDBusConnection *connection, const char *sender,
                    const char *path, guint32 code) {
    g_autoptr(GError) error = NULL;
    g_dbus_connection_emit_signal(
        connection, sender, path, "org.freedesktop.portal.Request", "Response",
        g_variant_new("(u@a{sv})", code, g_variant_new_array(G_VARIANT_TYPE("{sv}"), NULL, 0)),
        &error);
    g_assert_no_error(error);
    flush(connection);
}

static void open_directory(GDBusConnection *connection, const char *sender,
                           GDBusMethodInvocation *call, GVariant *args, Fixture *fixture) {
    const char *window, *token;
    gint fd_index;
    g_autoptr(GVariant) options = NULL;
    g_variant_get(args, "(&sh@a{sv})", &window, &fd_index, &options);
    g_assert_cmpstr(window, ==, "");
    g_assert_true(g_variant_lookup(options, "handle_token", "&s", &token));
    g_assert_cmpuint(g_variant_n_children(options), ==, 1);
    g_assert_cmpstr(token, !=, "");
    check_first_descriptor(call, fd_index, fixture->first);

    g_assert_true(g_dbus_is_unique_name(sender));
    g_autofree char *client = g_strdup(sender + 1);
    g_strdelimit(client, ".", '_');
    g_autofree char *path =
        g_strdup_printf("/org/freedesktop/portal/desktop/request/%s/%s", client, token);
    g_assert_true(g_variant_is_object_path(path));

    if (fixture->early_response) {
        respond(connection, sender, path, 0);
        g_dbus_method_invocation_return_value(call, g_variant_new("(o)", path));
        report("early-response");
        return;
    }

    g_dbus_method_invocation_return_value(call, g_variant_new("(o)", path));
    flush(connection);
    report("method-reply");
    // The test controls the second message. A method reply is not a portal outcome.
    char control[16];
    g_assert_nonnull(fgets(control, sizeof control, stdin));
    g_assert_cmpstr(control, ==, "cancel\n");
    respond(connection, sender, path, 1);
    report("cancel-response");
}

static void notify(GDBusMethodInvocation *call, GVariant *args) {
    const char *icon, *title, *body;
    g_variant_get_child(args, 2, "&s", &icon);
    g_variant_get_child(args, 3, "&s", &title);
    g_variant_get_child(args, 4, "&s", &body);
    g_assert_cmpstr(icon, ==, "wardian-test-icon");
    g_assert_cmpstr(title, ==, "Wardian Linux fixture");
    g_assert_cmpstr(body, ==, "Synthetic notification on the isolated bus");
    g_dbus_method_invocation_return_value(call, g_variant_new("(u)", (guint32)42));
    report("notify");
}

static void method_call(GDBusConnection *connection, const char *sender,
                        const char *object_path G_GNUC_UNUSED, const char *interface G_GNUC_UNUSED,
                        const char *method, GVariant *args, GDBusMethodInvocation *call, void *data) {
    Fixture *fixture = data;
    if (g_str_equal(method, "GetCapabilities")) {
        g_dbus_method_invocation_return_value(call, g_variant_new("(^as)", (const char *[]){"body", NULL}));
        return;
    }
    if (g_str_equal(method, "GetServerInformation")) {
        g_dbus_method_invocation_return_value(call, g_variant_new("(ssss)", "Wardian fixture", "test", "1", "1.2"));
        return;
    }

    g_assert_cmpstr(method, ==, fixture->expected_method);
    g_assert_cmpuint(++fixture->calls, ==, 1);
    if (g_str_equal(method, "ShowItems")) {
        show_items(call, args, fixture);
    } else if (g_str_equal(method, "OpenDirectory")) {
        open_directory(connection, sender, call, args, fixture);
    } else if (g_str_equal(method, "Notify")) {
        notify(call, args);
    } else {
        g_error("Unexpected peer method: %s", method);
    }
}

static GVariant *get_property(GDBusConnection *connection G_GNUC_UNUSED,
                              const char *sender G_GNUC_UNUSED, const char *object_path G_GNUC_UNUSED,
                              const char *interface G_GNUC_UNUSED, const char *property,
                              GError **error G_GNUC_UNUSED, void *data) {
    Fixture *fixture = data;
    g_assert_cmpstr(fixture->expected_method, ==, "OpenDirectory");
    g_assert_cmpstr(property, ==, "version");
    return g_variant_new_uint32(3);
}

static gboolean stdin_closed(gint fd G_GNUC_UNUSED, GIOCondition condition G_GNUC_UNUSED,
                             gpointer data) {
    g_main_loop_quit(data);
    return G_SOURCE_REMOVE;
}

static void export_service(GDBusConnection *connection, GDBusNodeInfo *node,
                           const char *name, const char *path, const char *interface,
                           Fixture *fixture) {
    g_autoptr(GError) error = NULL;
    static const GDBusInterfaceVTable handlers = {
        .method_call = method_call,
        .get_property = get_property,
    };
    guint registration = g_dbus_connection_register_object(
        connection, path, g_dbus_node_info_lookup_interface(node, interface),
        &handlers, fixture, NULL, &error);
    g_assert_no_error(error);
    g_assert_cmpuint(registration, !=, 0);

    // RequestName result 1 is primary ownership. Report readiness only after
    // both the exported object and the well-known name belong to this peer.
    g_autoptr(GVariant) reply = g_dbus_connection_call_sync(
        connection, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "RequestName", g_variant_new("(su)", name, (guint32)4), G_VARIANT_TYPE("(u)"),
        G_DBUS_CALL_FLAGS_NONE, -1, NULL, &error);
    g_assert_no_error(error);
    guint32 ownership;
    g_variant_get(reply, "(u)", &ownership);
    g_assert_cmpuint(ownership, ==, 1);
}

int main(int argc, char **argv) {
    g_assert_cmpint(argc, ==, 4);
    const char *name, *path, *interface;
    Fixture fixture = {.first = argv[2], .second = argv[3]};
    if (g_str_equal(argv[1], "file-manager")) {
        name = FILE_MANAGER;
        path = "/org/freedesktop/FileManager1";
        interface = FILE_MANAGER;
        fixture.expected_method = "ShowItems";
    } else if (g_str_has_prefix(argv[1], "portal-")) {
        name = PORTAL;
        path = "/org/freedesktop/portal/desktop";
        interface = OPEN_URI;
        fixture.expected_method = "OpenDirectory";
        fixture.early_response = g_str_equal(argv[1], "portal-early");
    } else {
        g_assert_cmpstr(argv[1], ==, "notification");
        name = NOTIFICATIONS;
        path = "/org/freedesktop/Notifications";
        interface = NOTIFICATIONS;
        fixture.expected_method = "Notify";
    }

    const char *address = g_getenv("DBUS_SESSION_BUS_ADDRESS");
    g_assert_nonnull(address);
    g_autoptr(GError) error = NULL;
    g_autoptr(GDBusConnection) connection = g_dbus_connection_new_for_address_sync(
        address, G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT |
                 G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION, NULL, NULL, &error);
    g_assert_no_error(error);
    g_assert_nonnull(connection);
    g_dbus_connection_set_exit_on_close(connection, TRUE);

    g_autoptr(GDBusNodeInfo) node = g_dbus_node_info_new_for_xml(interface_xml, &error);
    g_assert_no_error(error);
    export_service(connection, node, name, path, interface, &fixture);
    if (g_str_equal(name, FILE_MANAGER)) {
        // A successful FileManager1 call must not even probe the portal.
        export_service(connection, node, PORTAL, "/org/freedesktop/portal/desktop",
                       OPEN_URI, &fixture);
    }
    report("ready");

    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    g_unix_fd_add(STDIN_FILENO, G_IO_HUP, stdin_closed, loop);
    g_main_loop_run(loop);
    return 0;
}
