-- Battery reader for the BQ27220 fuel gauge on the board I2C bus.
--
-- The gauge sits at address 0x55 on I2C port 0. State of charge drives the
-- page footer percentage and current shows whether the battery is charging;
-- failures are reported to the caller so the page can hide the indicator
-- without interrupting reply display.

local M = {}

local I2C_PORT = 0
local GAUGE_ADDR = 0x55
local REG_CURRENT = 0x0C
local REG_SOC = 0x2C
local BYTES = 2

local Reader = {}
Reader.__index = Reader

local function u16le(data)
    if type(data) ~= "string" or #data < BYTES then
        error("short fuel gauge response", 0)
    end
    return string.byte(data, 1) + string.byte(data, 2) * 256
end

function Reader:read_soc()
    return u16le(self._dev:read(BYTES, REG_SOC))
end

-- Positive current charges the battery, negative current discharges it.
function Reader:read_current()
    local value = u16le(self._dev:read(BYTES, REG_CURRENT))
    if value >= 0x8000 then
        value = value - 0x10000
    end
    return value
end

function Reader:close()
    if self._dev then
        local dev = self._dev
        self._dev = nil
        pcall(function()
            dev:close()
        end)
    end
    if self._bus then
        local bus = self._bus
        self._bus = nil
        pcall(function()
            bus:close()
        end)
    end
end

Reader.__close = Reader.close
Reader.__gc = Reader.close

function M.open()
    local ok_i2c, i2c = pcall(require, "i2c")
    if not ok_i2c or type(i2c) ~= "table" then
        return nil, "i2c unavailable"
    end
    local ok_bus, bus = pcall(i2c.borrow, I2C_PORT)
    if not ok_bus then
        return nil, tostring(bus)
    end
    local ok_dev, dev = pcall(function()
        -- Omitting the speed inherits the initialized board bus frequency.
        return bus:device(GAUGE_ADDR)
    end)
    if not ok_dev then
        pcall(function()
            bus:close()
        end)
        return nil, tostring(dev)
    end
    return setmetatable({_bus = bus, _dev = dev}, Reader)
end

return M
