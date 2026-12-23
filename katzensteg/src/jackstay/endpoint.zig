//! Same-user local setup endpoints. No selection preface or private media protocol.
const std = @import("std");
const os = @import("platform");
const builtin = @import("builtin");

extern "c" fn getpeereid(c_int, *c_uint, *c_uint) c_int;

pub fn sameUser(fd: i32) !void {
    var uid: c_uint = undefined;
    if (builtin.os.tag == .macos) {
        var gid: c_uint = undefined;
        if (getpeereid(fd, &uid, &gid) != 0) return error.PeerIdentityUnavailable;
    } else {
        var credentials: extern struct { pid: c_int, uid: c_uint, gid: c_uint } = undefined;
        var len: std.c.socklen_t = @sizeOf(@TypeOf(credentials));
        if (std.c.getsockopt(fd, std.posix.SOL.SOCKET, std.os.linux.SO.PEERCRED, @ptrCast(&credentials), &len) != 0 or len != @sizeOf(@TypeOf(credentials))) return error.PeerIdentityUnavailable;
        uid = credentials.uid;
    }
    if (uid != std.c.geteuid()) return error.PeerNotAuthorized;
}

pub fn connect(path: []const u8) !i32 {
    const addr = try os.net.Address.initUnix(path);
    const fd = try os.posix.socket(std.posix.AF.UNIX, std.posix.SOCK.STREAM | std.posix.SOCK.CLOEXEC, 0);
    errdefer os.posix.close(fd);
    try os.posix.connect(fd, &addr.any, addr.getOsSockLen());
    try sameUser(fd);
    return fd;
}

pub const Listener = struct {
    io: std.Io,
    allocator: std.mem.Allocator,
    fd: i32,
    path: [:0]const u8,
    inode: os.fs.File.INode,

    pub fn init(io: std.Io, allocator: std.mem.Allocator, path: []const u8) !Listener {
        if (!std.fs.path.isAbsolute(path)) return error.AbsoluteEndpointRequired;
        // Checked here, as a consumer would only find out by failing to connect.
        _ = try os.net.Address.initUnix(path);
        const owned = try allocator.dupeZ(u8, path);
        errdefer allocator.free(owned);
        // A consumer connects as soon as the path appears, so the socket listens under a name of
        // its own beside it first. The link then fails on a path that exists: never replace
        // another publication, even if its owner appears dead.
        var tag: [4]u8 = undefined;
        io.random(&tag);
        const staged = try std.fmt.allocPrintSentinel(allocator, "{s}/.{x}", .{ std.fs.path.dirname(path) orelse "/", &tag }, 0);
        defer allocator.free(staged);
        const addr = try os.net.Address.initUnix(staged);
        const fd = try os.posix.socket(std.posix.AF.UNIX, std.posix.SOCK.STREAM | std.posix.SOCK.CLOEXEC | std.posix.SOCK.NONBLOCK, 0);
        errdefer os.posix.close(fd);
        try os.posix.bind(fd, &addr.any, addr.getOsSockLen());
        defer _ = std.c.unlink(staged);
        if (std.c.chmod(staged, 0o600) != 0) return error.EndpointPermissions;
        try os.posix.listen(fd, 16);
        if (std.c.link(staged, owned) != 0) return switch (std.posix.errno(-1)) {
            .EXIST => error.AddressInUse,
            else => error.EndpointUnavailable,
        };
        errdefer _ = std.c.unlink(owned);
        const info = try os.fs.cwd(io).statFile(path);
        return .{ .io = io, .allocator = allocator, .fd = fd, .path = owned, .inode = info.inode };
    }

    pub fn accept(self: *Listener) !?i32 {
        const fd = os.posix.accept(self.fd, null, null, std.posix.SOCK.CLOEXEC) catch |err| switch (err) {
            error.WouldBlock => return null,
            else => return err,
        };
        errdefer os.posix.close(fd);
        // Darwin accepted sockets inherit NONBLOCK; Jackstay owns blocking setup.
        const flags = try os.posix.fcntl(fd, std.posix.F.GETFL, 0);
        var typed: std.posix.O = @bitCast(@as(u32, @intCast(flags)));
        typed.NONBLOCK = false;
        _ = try os.posix.fcntl(fd, std.posix.F.SETFL, @as(u32, @bitCast(typed)));
        try sameUser(fd);
        return fd;
    }

    pub fn deinit(self: *Listener) void {
        os.posix.close(self.fd);
        if (os.fs.cwd(self.io).statFile(self.path)) |info| {
            if (info.inode == self.inode) os.fs.deleteFileAbsolute(self.io, self.path) catch {};
        } else |_| {}
        self.allocator.free(self.path);
    }
};
